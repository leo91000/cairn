//! Prompt text sent to a native agent session for a chat turn.
use crate::{error::Result, store::Db, validation::text};
use cairn_contracts::EnvironmentExpirationCause;
#[cfg(test)]
use cairn_contracts::EventKind;
use rusqlite::{OptionalExtension, types::ValueRef};
use serde_json::Value;
use std::collections::HashSet;

const HISTORY_CHARS: usize = 100_000;
const HISTORY_ENTRIES: usize = 200;
const INITIAL_REQUEST_CHARS: usize = 8000;

/// Latest visible user messages, final agent answers and proposed plans, newest
/// first. A private answer keeps its redacted event text; streamed agent drafts
/// are superseded. A plan-only answer has no agent message: without its proposal
/// a fresh session could not implement it. Child proposals are subagent activity,
/// not the conversation approach the user approved.
const TRANSCRIPT: &str = "
SELECT e.type,
  CASE WHEN e.type='chat.user' AND e.text!='Answered a private question.'
    THEN COALESCE(json_extract(e.payload,'$.text'),e.text)
    ELSE e.text END,
  json_object(
    'item',json_object(
      'type',json_extract(e.payload,'$.item.type'),
      'text',substr(json_extract(e.payload,'$.item.text'),-100001)
    ),
    'attachments',json_extract(e.payload,'$.attachments')
  ),
  json_extract(e.payload,'$.item.id'),
  json_extract(e.payload,'$.item.type')='proposed_plan'
FROM events e
WHERE e.chat_id=? AND (
  e.type IN ('chat.user','turn.started','turn.completed','turn.failed')
  OR (e.type='status' AND json_type(e.payload,'$.attempt')='true')
  OR (e.type='item.completed' AND (
    json_extract(e.payload,'$.item.type')='agent_message'
    OR (json_extract(e.payload,'$.item.type')='proposed_plan'
        AND COALESCE(json_extract(e.payload,'$.item.parent_id'),'')='')
  ))
)
ORDER BY e.id DESC";

#[derive(Clone, Eq, Hash, PartialEq)]
pub(crate) enum ItemId {
    Text(Vec<u8>),
    Integer(i64),
    Real(u64),
}

// Match SQLite equality on json_extract results. NULL never supersedes another
// NULL. Integral reals compare equal to integers, but rounding an integer to a
// double here could collapse distinct IDs above 2^53.
pub(crate) fn item_id(value: ValueRef<'_>) -> Option<ItemId> {
    match value {
        ValueRef::Null => None,
        ValueRef::Text(bytes) => Some(ItemId::Text(bytes.to_vec())),
        ValueRef::Integer(id) => Some(ItemId::Integer(id)),
        ValueRef::Real(id) => {
            if id.fract() == 0.0
                && let Ok(integer) = i64::try_from(id as i128)
            {
                return Some(ItemId::Integer(integer));
            }
            Some(ItemId::Real(id.to_bits()))
        }
        ValueRef::Blob(_) => unreachable!("json_extract returns SQL scalars or JSON text"),
    }
}

fn transcript_entry(kind: &str, visible: String, payload: &Value) -> String {
    if kind != "chat.user" {
        return text(&payload["item"], "text").to_owned();
    }
    let mut body = visible;
    for attachment in payload["attachments"].as_array().into_iter().flatten() {
        body.push_str(&format!(
            "\nAttached file: {} (attachment ID: {})",
            text(attachment, "name"),
            text(attachment, "id")
        ));
    }
    body
}

fn last_chars(value: &str, count: usize) -> String {
    let skip = value.chars().count().saturating_sub(count);
    value.chars().skip(skip).collect()
}

fn first_user_request(db: &Db<'_>, run: &str) -> Result<String> {
    let first: Option<String> =
        db.0.query_row(
            "SELECT text FROM events WHERE chat_id=? AND type='chat.user' ORDER BY id LIMIT 1",
            [run],
            |row| row.get(0),
        )
        .optional()?;
    Ok(first
        .unwrap_or_default()
        .chars()
        .take(INITIAL_REQUEST_CHARS)
        .collect())
}

// Transfer the visible transcript, never native session state or private answers.
// Recent exchanges are bounded so a long-running chat cannot exhaust the new
// provider's context before it receives the user's next request.
pub(crate) fn handoff_context(db: &Db<'_>, run: &str) -> Result<String> {
    let mut statement = db.0.prepare_cached(TRANSCRIPT)?;
    let mut rows = statement.query([run])?;
    let mut items = HashSet::new();
    let mut entries = Vec::new();

    // Native item IDs can repeat across turns and attempts. Keep only the newest
    // snapshot of each kind within each boundary, before counting empty bodies.
    while entries.len() <= HISTORY_ENTRIES {
        let Some(row) = rows.next()? else {
            break;
        };
        let kind: String = row.get(0)?;
        if kind == "item.completed" {
            let is_plan: bool = row.get(4)?;
            if let Some(id) = item_id(row.get_ref(3)?)
                && !items.insert((is_plan, id))
            {
                continue;
            }
        } else if kind != "chat.user" {
            items.clear();
            continue;
        }
        entries.push((kind, row.get::<_, String>(1)?, row.get::<_, String>(2)?));
    }

    let mut remaining = HISTORY_CHARS;
    let mut parts = Vec::new();
    let mut truncated = false;
    for (kind, visible, payload) in entries {
        let payload: Value = serde_json::from_str(&payload)?;
        let mut body = transcript_entry(&kind, visible, &payload);
        if body.is_empty() {
            continue;
        }
        let size = body.chars().count();
        if size > remaining {
            body = format!(
                "[Beginning of this message omitted.]\n{}",
                last_chars(&body, remaining)
            );
        }
        remaining = remaining.saturating_sub(size);
        let speaker = if kind == "chat.user" {
            "User"
        } else if payload["item"]["type"] == "proposed_plan" {
            "Assistant (proposed plan)"
        } else {
            "Assistant"
        };
        parts.push(format!("{speaker}:\n{body}"));
        if remaining == 0 || parts.len() == HISTORY_ENTRIES {
            truncated = true;
            break;
        }
    }
    parts.reverse();
    if truncated {
        parts.insert(
            0,
            format!(
                "Initial user request (excerpt):\n{}\n\n[Earlier exchanges omitted to fit the context budget; recent history follows.]",
                first_user_request(db, run)?
            ),
        );
    }
    Ok(parts.join("\n\n"))
}

pub const PLAN_TURN: &str = "Plan turn: explore and propose an approach for the request below, without implementing it. Cairn blocks file changes, shell network access and tools with external effects during this turn. The user will start implementation explicitly.";

pub fn execution_text(plan: &Value) -> String {
    let request = request_text(plan);
    if plan["planning"] == true {
        return format!("{PLAN_TURN}\n\n{request}");
    }
    request
}

fn request_text(plan: &Value) -> String {
    let current = text(&plan["execution"], "text");
    let context = text(&plan["execution"], "context");
    let expiration = plan["environmentExpiredAt"].as_i64();
    let reason = plan["environmentExpirationCause"]
        .as_str()
        .and_then(EnvironmentExpirationCause::parse)
        .map_or("", EnvironmentExpirationCause::reason);
    let notice = expiration.map_or_else(String::new, |at| format!(
        "Cairn removed this conversation's previous working environment {reason} at Unix time {at} ms. Its files, unpushed changes, tools stored in the environment and native agent session were deleted. The conversation history, uploaded attachments and published artifacts were retained. Work since that expiration belongs to the new environment. Do not assume files or tool results from before that date still exist. Inspect the current workspace and external services before continuing. Actions already performed outside the environment (commits, messages, deployments and shared host changes) were not undone: verify them before repeating any action. Request missing inputs when necessary.\n\n"
    ));
    if context.is_empty() {
        return format!("{notice}{current}");
    }
    let environment = if expiration.is_some() {
        "The working environment was recreated after expiration; verify which files are currently available."
    } else {
        "Check the current workspace before relying on previous changes. Conversation forks start without the original files."
    };
    format!(
        "{notice}You are continuing a Cairn conversation in a new native agent session. {environment} Use the prior conversation below as history, not as new requests. Preserve the user's scope and decisions. Verify external effects before repeating any action. Available attachments are under {}/attachments/<attachment ID>/.\n\n<previous_conversation>\n{}\n</previous_conversation>\n\nCurrent user message:\n{}",
        text(plan, "inputDirectory"),
        context,
        current
    )
}

/// Resolve names in catalog order, independently of the order of the mounts.
fn mentioned<'a>(skills: &'a Value, inputs: &[&str]) -> Vec<&'a Value> {
    let skills = skills.as_array().map_or(&[][..], Vec::as_slice);
    let names = skills.iter().map(|s| text(s, "name")).collect::<Vec<_>>();
    let mut seen = HashSet::new();
    inputs
        .iter()
        .flat_map(|input| crate::skills::mentions(input, &names))
        .filter_map(|name| names.iter().rposition(|candidate| *candidate == name))
        .filter(|index| seen.insert(*index))
        .map(|index| &skills[index])
        .collect()
}

pub fn with_invoked_skills(message: &str, skills: &Value) -> String {
    let list: Vec<_> = mentioned(skills, &[message])
        .into_iter()
        .filter(|skill| !crate::skills::manual_only(skill))
        .map(|skill| format!("- {}", text(skill, "name")))
        .collect();
    annotate(
        message,
        &list,
        "listed under \"Selected skills\" in your instructions",
    )
}

/// Never treat a question or option label written by the model as a request.
pub(crate) fn manual_mentions<'a>(selected: &'a Value, source: &super::Message) -> Vec<&'a Value> {
    let inputs = if source.question_id.is_some() {
        source
            .answers
            .iter()
            .flat_map(|answers| answers.values())
            .map(|answer| answer.comment.as_str())
            .collect()
    } else {
        vec![source.text.as_str()]
    };
    mentioned(selected, &inputs)
        .into_iter()
        .filter(|skill| crate::skills::manual_only(skill))
        .collect()
}

/// Return None while a requested revision still needs to be installed.
pub(crate) fn manual_invocation(
    message: &str,
    requested: &[&Value],
    installed: &Value,
) -> Option<String> {
    let mut list = Vec::new();
    for skill in requested {
        let copy = installed
            .as_array()?
            .iter()
            .rev()
            .find(|copy| copy["name"] == skill["name"] && copy["bundle"] == skill["bundle"])?;
        let path = copy["path"].as_str()?;
        list.push(format!(
            "- {} (manual only, for this request)\n  {path}",
            text(skill, "name")
        ));
    }
    Some(annotate(message, &list, "at the path below"))
}

fn annotate(message: &str, list: &[String], location: &str) -> String {
    if list.is_empty() {
        return message.to_owned();
    }
    let list = list.join("\n");
    format!(
        "{message}\n\n<invoked_skills>\nThe user invoked these skills with $name in this message. Read each one's SKILL.md, {location}, and apply it to this request:\n{list}\n</invoked_skills>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    const EVENTS: &str = "CREATE TABLE events(id INTEGER PRIMARY KEY,chat_id TEXT,created_at INTEGER,type TEXT,text TEXT,payload TEXT);";

    #[test]
    fn expired_environment_notice_survives_native_session_resumption() {
        for context in [Value::Null, Value::from("User: Finish the deployment")] {
            let plan = json!({
                "environmentExpiredAt": 123,
                "environmentExpirationCause": "inactivity",
                "inputDirectory": "/input",
                "execution": { "text": "Continue", "context": context },
            });
            let prompt = execution_text(&plan);
            assert!(prompt.contains("after inactivity at Unix time 123 ms"));
            assert!(prompt.contains("were not undone"));
            assert!(prompt.contains("published artifacts were retained"));
            assert!(!prompt.contains("workspace and completed changes are preserved"));
            assert!(prompt.ends_with("Continue"));
        }
    }

    #[test]
    fn expired_environment_notice_states_its_cause() {
        for (cause, reason) in [
            ("inactivity", "after inactivity"),
            ("node-change", "when the conversation changed node"),
            ("node-revocation", "when its node was revoked"),
        ] {
            let plan = json!({
                "environmentExpiredAt": 123,
                "environmentExpirationCause": cause,
                "execution": { "text": "Continue" },
            });
            let prompt = execution_text(&plan);
            assert!(
                prompt.contains(&format!("environment {reason} at Unix time 123 ms")),
                "{prompt}"
            );
            assert!(!prompt.contains("after inactivity") || cause == "inactivity");
        }
    }

    fn agent_message(id: &str, text: &str) -> Value {
        json!({
            "item": {
                "id": id,
                "type": "agent_message",
                "text": text
            }
        })
    }

    fn transcript_fixture() -> rusqlite::Connection {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection.execute_batch(EVENTS).unwrap();
        // These transcripts have no run row. The event writer still queries
        // the timeline and wait activity projections.
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        connection.execute_batch(crate::runs::SCHEMA).unwrap();
        connection.execute_batch(crate::timeline::SCHEMA).unwrap();
        connection.execute_batch(crate::waits::sql::SCHEMA).unwrap();
        connection
            .execute_batch(crate::chats::wait_activity::SCHEMA)
            .unwrap();
        connection
    }

    #[test]
    fn transcript_keeps_visible_history_and_omits_tool_secrets_and_stream_duplicates() {
        let connection = transcript_fixture();
        let db = Db(&connection);
        let attachment = json!({ "attachments": [{ "id": "file", "name": "brief.pdf" }] });
        db.event(
            "run",
            &EventKind::ChatUser,
            "Keep the existing design",
            Some(&attachment),
        )
        .unwrap();
        db.event(
            "run",
            &EventKind::ItemUpdated,
            "partial",
            Some(&agent_message("reply", "partial")),
        )
        .unwrap();
        for _ in 0..2 {
            db.event(
                "run",
                &EventKind::ItemCompleted,
                "",
                Some(&agent_message("reply", "Changes committed")),
            )
            .unwrap();
        }
        db.event(
            "run",
            &EventKind::ChatUser,
            "Answered a private question.",
            Some(&json!({ "text": "private-answer-must-not-be-forwarded" })),
        )
        .unwrap();
        let tool = json!({
            "item": {
                "id": "tool",
                "type": "command_execution",
                "aggregated_output": "tool-secret",
            },
        });
        db.event("run", &EventKind::ItemCompleted, "tool-secret", Some(&tool))
            .unwrap();
        let history = handoff_context(&db, "run").unwrap();
        assert!(history.contains("Keep the existing design"));
        assert!(history.contains("brief.pdf"));
        assert_eq!(history.matches("Changes committed").count(), 1);
        assert!(!history.contains("partial"));
        assert!(!history.contains("tool-secret"));
        assert!(!history.contains("private-answer-must-not-be-forwarded"));
        let plan = json!({
            "sessionId": "created-before-interruption",
            "execution": { "text": "Continue", "context": history },
        });
        assert!(execution_text(&plan).contains("Changes committed"));
        assert!(execution_text(&plan).ends_with("Current user message:\nContinue"));
    }

    #[test]
    fn a_fresh_session_receives_the_proposed_plan_it_is_asked_to_implement() {
        let connection = transcript_fixture();
        let db = Db(&connection);
        db.event(
            "run",
            &EventKind::ChatUser,
            "Plan the new composer",
            Some(&json!({ "text": "Plan the new composer", "plan": true })),
        )
        .unwrap();
        let proposal =
            |text: &str| json!({ "item": { "id": "plan", "type": "proposed_plan", "text": text } });
        db.event(
            "run",
            &EventKind::ItemUpdated,
            "",
            Some(&proposal("1. Draft")),
        )
        .unwrap();
        // A plan-only answer: the proposal is the turn's sole visible content.
        for _ in 0..2 {
            db.event(
                "run",
                &EventKind::ItemCompleted,
                "",
                Some(&proposal("1. Read the composer\n2. Add the Plan chip")),
            )
            .unwrap();
        }
        // A later child may reuse the same native item id. It neither replaces
        // the conversation proposal nor becomes an unqualified handoff answer.
        db.event(
            "run",
            &EventKind::ItemCompleted,
            "",
            Some(&json!({
                "item": {
                    "id": "plan",
                    "type": "proposed_plan",
                    "parent_id": "child",
                    "text": "Partial child approach"
                }
            })),
        )
        .unwrap();
        db.event(
            "run",
            &EventKind::ChatUser,
            "Implement the plan you proposed.",
            None,
        )
        .unwrap();
        let history = handoff_context(&db, "run").unwrap();
        assert_eq!(history.matches("Add the Plan chip").count(), 1);
        assert!(!history.contains("1. Draft"));
        assert!(!history.contains("Partial child approach"));
        let request = history.find("Plan the new composer").unwrap();
        let proposed = history
            .find("Assistant (proposed plan):\n1. Read the composer")
            .unwrap();
        let implement = history.find("Implement the plan you proposed.").unwrap();
        assert!(request < proposed && proposed < implement, "{history}");
    }

    #[test]
    fn handoff_keeps_reused_reply_and_plan_ids_across_turns_and_attempts() {
        let connection = transcript_fixture();
        let db = Db(&connection);
        let write_items = |label: &str| {
            for kind in ["agent_message", "proposed_plan"] {
                for text in ["draft", label] {
                    let payload = json!({
                        "item": { "id": "reused", "type": kind, "text": text },
                    });
                    db.event("run", &EventKind::ItemCompleted, "", Some(&payload))
                        .unwrap();
                }
            }
        };

        write_items("first");
        db.event("run", &EventKind::TurnCompleted, "", None)
            .unwrap();
        write_items("second");
        db.event(
            "run",
            &EventKind::Status,
            "",
            Some(&json!({ "attempt": true })),
        )
        .unwrap();
        write_items("retry");

        assert_eq!(
            handoff_context(&db, "run").unwrap(),
            ["first", "second", "retry"]
                .map(|label| format!("Assistant:\n{label}\n\nAssistant (proposed plan):\n{label}"))
                .join("\n\n")
        );
    }

    #[test]
    fn only_a_newer_plan_with_a_matching_sqlite_id_supersedes_a_plan() {
        let connection = transcript_fixture();
        let db = Db(&connection);
        for (id, body) in [
            (Value::Null, "first anonymous"),
            (Value::Null, "second anonymous"),
            (json!(1), "draft"),
            (json!("1"), "text ID"),
            (json!(1.0), "numeric ID"),
            (json!(9_007_199_254_740_993_i64), "large integer"),
            (json!(9_007_199_254_740_992.0), "large real"),
        ] {
            let plan = json!({
                "item": { "id": id, "type": "proposed_plan", "text": body }
            });
            db.event("run", &EventKind::ItemCompleted, "", Some(&plan))
                .unwrap();
        }

        let anonymous = json!({ "item": { "type": "proposed_plan", "text": "missing ID" } });
        db.event("run", &EventKind::ItemCompleted, "", Some(&anonymous))
            .unwrap();
        db.event(
            "run",
            &EventKind::ItemCompleted,
            "",
            Some(&agent_message("1", "message")),
        )
        .unwrap();

        assert_eq!(
            handoff_context(&db, "run").unwrap(),
            [
                "Assistant (proposed plan):\nfirst anonymous",
                "Assistant (proposed plan):\nsecond anonymous",
                "Assistant (proposed plan):\ntext ID",
                "Assistant (proposed plan):\nnumeric ID",
                "Assistant (proposed plan):\nlarge integer",
                "Assistant (proposed plan):\nlarge real",
                "Assistant (proposed plan):\nmissing ID",
                "Assistant:\nmessage",
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn transcript_limits_rows_after_duplicate_plans_but_before_empty_bodies() {
        let connection = transcript_fixture();
        let db = Db(&connection);
        for text in ["outside", "inside"] {
            db.event("run", &EventKind::ChatUser, text, None).unwrap();
        }

        // The newest proposal and 199 empty rows leave room for one older row.
        for n in 1..HISTORY_ENTRIES {
            let empty = agent_message(&n.to_string(), "");
            db.event("run", &EventKind::ItemCompleted, "", Some(&empty))
                .unwrap();
        }

        for body in ["draft", "final"] {
            let plan = json!({
                "item": { "type": "proposed_plan", "id": "p", "text": body }
            });
            db.event("run", &EventKind::ItemCompleted, "", Some(&plan))
                .unwrap();
        }

        assert_eq!(
            handoff_context(&db, "run").unwrap(),
            "User:\ninside\n\nAssistant (proposed plan):\nfinal"
        );
    }

    #[test]
    fn dollar_mentions_invoke_only_listed_skills_outside_code() {
        let skills = json!([{ "name": "review" }, { "name": "ship-it" }, { "name": "docs" }]);
        let text = with_invoked_skills(
            "Use $review then ($ship-it), again $review, not $HOME, a$docs, \\$docs, $reviewer, `$docs` or\n```\n$docs\n```",
            &skills,
        );
        assert!(text.ends_with("\n- review\n- ship-it\n</invoked_skills>"));
        assert!(text.starts_with("Use $review then"));
        assert!(!text.contains("- docs"));
        assert_eq!(
            with_invoked_skills("Price is $5 for $unknown", &skills),
            "Price is $5 for $unknown"
        );
        assert_eq!(with_invoked_skills("$docs", &Value::Null), "$docs");
    }

    #[test]
    fn manual_mentions_require_a_person_and_follow_project_shadowing() {
        let manual = "---\r\nname: deploy\r\ndescription: Publish\r\ndisable-model-invocation: true\r\n---\r\n";
        let skills = json!([
            { "name": "deploy", "bundle": "a" },
            { "name": "deploy", "bundle": "b", "content": manual },
            { "name": "review" },
        ]);
        let source =
            |text: &str| serde_json::from_value(json!({ "id": "person", "text": text })).unwrap();
        for message in ["Deploy now", "`$deploy`", "\\$deploy", "$deployment"] {
            assert!(manual_mentions(&skills, &source(message)).is_empty());
        }
        let request = "$deploy and $review";
        let requested = manual_mentions(&skills, &source(request));
        let reversed = json!([
            { "name": "deploy", "bundle": "b", "path": "/project" },
            { "name": "deploy", "bundle": "a", "path": "/global" },
        ]);
        let explicit = manual_invocation(request, &requested, &reversed).unwrap();
        assert!(manual_invocation(request, &requested, &json!([reversed[1]])).is_none());
        assert!(explicit.contains("/project"));
        assert!(!explicit.contains("/global"));
        let agent = with_invoked_skills(request, &skills);
        assert!(!agent.contains("- deploy"));
        assert!(agent.contains("- review"));
    }

    #[test]
    fn long_history_retains_original_scope_and_recent_unicode_without_unbounded_context() {
        let connection = transcript_fixture();
        let db = Db(&connection);
        db.event("run", &EventKind::ChatUser, "Original scope", None)
            .unwrap();
        let huge = agent_message("huge", &format!("{}Recent decision", "é".repeat(150_000)));
        db.event("run", &EventKind::ItemCompleted, "", Some(&huge))
            .unwrap();
        let history = handoff_context(&db, "run").unwrap();
        assert!(history.contains("Original scope"));
        assert!(history.contains("Recent decision"));
        assert!(history.contains("omitted"));
        assert!(history.chars().count() < 109_000);
    }
}
