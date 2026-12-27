//! A scheduled conversation can refresh its own fixed launch text (ADR-0112).
//! This path is local to replacement and never establishes general authorship.
use super::*;
use crate::validation::text;
use regex::Regex;
use rusqlite::params;
use std::sync::LazyLock;

impl Author {
    pub(super) fn replacement_writer(
        &self,
        db: &Db<'_>,
        row: &RuleRow,
        next: &HookRuleDefinition,
    ) -> Result<Writer> {
        let Self::Agent(bearer, eligibility) = self else {
            return self.writer(db);
        };
        let Some(writer) = refresh(db, bearer, row, next)? else {
            return self.writer(db);
        };
        if !eligibility
            .current_membership(&row.creator_account_id, row.creator_access_id.as_deref())
        {
            return Err(Error::forbidden(
                "This schedule's creator no longer has access.",
            ));
        }
        Ok(writer)
    }
}

/// Validation can use the same saved authority without committing a write.
/// Only replacement checks fresh membership and can publish the version.
pub(super) fn refresh(
    db: &Db<'_>,
    bearer: &str,
    row: &RuleRow,
    next: &HookRuleDefinition,
) -> Result<Option<Writer>> {
    let run = crate::installation_mcp::authorize_in(db, bearer)?;
    let chat = text(&run, "chatId");
    let Some(origin) = engine::conversations::origin_rule_for_chat(db, chat)? else {
        return Ok(None);
    };
    let denied = || {
        Error::forbidden(
            "Only the original turn of an active schedule can refresh its own current launch prompt.",
        )
    };
    if origin.rule_id.to_string() != row.id
        || !origin.schedule
        || !run["chatExecution"]["operation"].is_null()
    {
        return Err(denied());
    }

    let conversation = db.conversation(chat)?.ok_or_else(denied)?;
    let agent = text(&run["snapshot"]["agent"], "id");
    let messages = db.conversation_messages(chat)?;
    let [message] = messages.as_slice() else {
        return Err(denied());
    };
    if conversation.lifecycle != ConversationLifecycle::Active
        || conversation.requested_by.is_some()
        || conversation.agent_id != agent
        || run["chatExecution"]["messageId"] != message.id
    {
        return Err(denied());
    }

    // The persisted event pins the version that actually fired, independently
    // of a fresh revision the agent could obtain by reading the rule again.
    let launched: bool = db.0.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM hook_rule_conversations h
            JOIN hook_rule_triggerings t ON t.rule_id=h.rule_id
                AND t.event_id=json_extract(h.origin,'$.eventId')
            JOIN conversation_entry_writers e ON e.chat_id=h.chat_id AND e.rule_id=h.rule_id
            JOIN conversation_turn_entries l ON l.chat_id=h.chat_id AND l.message_id=e.message_id
            WHERE h.chat_id=?1 AND h.rule_id=?2 AND h.creator_account_id=?3 AND h.agent_id=?4
                AND t.version=?5 AND e.writer='rule' AND e.message_id=?6
                AND e.digest=?7 AND l.grant_digest=?8
        )",
        params![
            chat,
            row.id,
            row.creator_account_id,
            agent,
            row.version,
            message.id,
            crate::conversation_writers::entry_digest(message)?,
            crate::mcps::grant_key(bearer)
        ],
        |r| r.get(0),
    )?;
    if !launched {
        return Err(denied());
    }
    let version = db
        .hook_rule_version(&row.id, row.version)?
        .ok_or_else(denied)?;
    if !blocks(db, row, &version.definition)?.is_empty() {
        return Err(denied());
    }
    if !prompt_only(&version.definition, next, agent) {
        return Err(Error::forbidden(
            "Change only the fixed prompt of this schedule's single startAgent action. Keep its code, agent, schedule and limits unchanged.",
        ));
    }

    Ok(Some(Writer {
        creator: creator(row),
        access_id: row.creator_access_id.clone(),
        source: HookRuleSource::InstallationAgent,
        conversation: Some(chat.to_owned()),
        origin: engine::conversations::native_origin(db, row, &version)?,
    }))
}

// Compare the entire typed definition after substituting just the prompt.
fn prompt_only(previous: &HookRuleDefinition, next: &HookRuleDefinition, agent: &str) -> bool {
    if !matches!(previous.trigger, HookRuleTrigger::Clock { .. }) {
        return false;
    }
    let mut expected = previous.clone();
    if let Some(handler) = &previous.handler {
        if handler
            .start_agent_id
            .unwrap_or(previous.execution_agent_id)
            .to_string()
            != agent
        {
            return false;
        }
        let Some(old) = previous.code.as_deref().and_then(prompt_parts) else {
            return false;
        };
        let Some(new) = next.code.as_deref().and_then(prompt_parts) else {
            return false;
        };
        if old != new {
            return false;
        }
        expected.code.clone_from(&next.code);
    } else {
        let Some((id, old)) = literal_prompt(&mut expected) else {
            return false;
        };
        let mut proposed = next.clone();
        let Some((_, new)) = literal_prompt(&mut proposed) else {
            return false;
        };
        if id.to_string() != agent || !valid_prompt(new) {
            return false;
        }
        old.clone_from(new);
    }
    expected == *next
}

fn literal_prompt(definition: &mut HookRuleDefinition) -> Option<(AgentId, &mut String)> {
    if definition.code.is_some() {
        return None;
    }
    let [step] = definition.steps.as_mut_slice() else {
        return None;
    };
    // The schedule editor can wrap the launch in an overlap check.
    let action = match step {
        RuleNode::Action { action, .. } => action,
        RuleNode::If {
            condition: RuleCondition::Not { condition },
            then,
            otherwise,
            ..
        } if matches!(**condition, RuleCondition::RuleConversationWorking {})
            && otherwise.is_empty() =>
        {
            let [RuleNode::Action { action, .. }] = then.as_mut_slice() else {
                return None;
            };
            action
        }
        _ => return None,
    };
    let RuleAction::StartAgent {
        agent_id,
        prompt,
        key: None,
        ..
    } = action
    else {
        return None;
    };
    match prompt {
        RuleValue::Literal {
            value: serde_json::Value::String(text),
        } => Some((*agent_id, text)),
        _ => None,
    }
}

fn valid_prompt(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 50_000
}

// Recognize only a complete single call with a constant, inline or returned
// by a zero-argument helper. Never infer a string boundary in arbitrary JS.
fn prompt_parts(source: &str) -> Option<(&str, &str)> {
    static LAUNCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?x)\A\s*await\s+cairn\.startAgent\s*\(\s*\{\s*prompt\s*:\s*",
            r"(?:(?P<call>[a-zA-Z_$][a-zA-Z0-9_$]*)\s*\(\s*\)|(?P<inline>`(?:[^`\\]|\\[`\\])*`))",
            r"(?:\s*,\s*unlessRuleWorking\s*:\s*(?:true|false))?\s*,?\s*\}\s*\)\s*;?\s*",
            r"(?:function\s+(?P<name>[a-zA-Z_$][a-zA-Z0-9_$]*)\s*\(\s*\)\s*\{\s*",
            r"return[\x20\t]*(?P<body>`(?:[^`\\]|\\[`\\])*`)\s*;?\s*\})?\s*\z",
        ))
        .unwrap()
    });
    let captures = LAUNCH.captures(source)?;
    if captures.name("call").map(|m| m.as_str()) != captures.name("name").map(|m| m.as_str()) {
        return None;
    }
    let literal = captures.name("inline").or_else(|| captures.name("body"))?;
    let (start, end) = (literal.start() + 1, literal.end() - 1);
    let prompt = &source[start..end];
    if prompt.contains("${") || !valid_prompt(prompt) {
        return None;
    }
    Some((&source[..start], &source[end..]))
}
