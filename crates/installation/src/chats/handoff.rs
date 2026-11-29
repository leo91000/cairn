//! Prompt text sent to a native agent session for a chat turn.
use crate::{error::Result, store::Db, validation::text};
use cairn_contracts::EnvironmentExpirationCause;
#[cfg(test)]
use cairn_contracts::EventKind;
use rusqlite::OptionalExtension;
use serde_json::Value;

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
  )
FROM events e
WHERE e.run_id=? AND (
  e.type='chat.user' OR (
    e.type='item.completed'
    AND json_extract(e.payload,'$.item.type')='agent_message'
    AND NOT EXISTS (
      SELECT 1 FROM events n
      WHERE n.run_id=e.run_id AND n.id>e.id
        AND n.type='item.completed' AND json_extract(n.payload,'$.item.type')='agent_message'
        AND json_extract(n.payload,'$.item.id')=json_extract(e.payload,'$.item.id')
    )
  ) OR (
    e.type='item.completed'
    AND json_extract(e.payload,'$.item.type')='proposed_plan'
    AND COALESCE(json_extract(e.payload,'$.item.parent_id'),'')=''
    AND NOT EXISTS (
      SELECT 1 FROM events n
      WHERE n.run_id=e.run_id AND n.id>e.id
        AND n.type='item.completed' AND json_extract(n.payload,'$.item.type')='proposed_plan'
        AND COALESCE(json_extract(n.payload,'$.item.parent_id'),'')=''
        AND json_extract(n.payload,'$.item.id')=json_extract(e.payload,'$.item.id')
    )
  )
)
ORDER BY e.id DESC LIMIT 201";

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
    if let Some(run) = db.run(run)?
        && let Some(prompt) = run["sourceTaskPrompt"].as_str()
    {
        return Ok(prompt.chars().take(INITIAL_REQUEST_CHARS).collect());
    }
    let first: Option<String> =
        db.0.query_row(
            "SELECT text FROM events WHERE run_id=? AND type='chat.user' ORDER BY id LIMIT 1",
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
    let entries = statement
        .query_map([run], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut remaining = HISTORY_CHARS;
    let mut parts = Vec::new();
    let mut truncated = false;
    for (kind, visible, payload) in entries {
        let payload: Value = payload
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or(Value::Null);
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
            truncated = true;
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
    } else if db
        .run(run)?
        .is_some_and(|run| run["sourceTaskPrompt"].is_string())
    {
        parts.insert(
            0,
            format!(
                "Original mission request:\n{}",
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
    let retired_shared_checkout = expiration.is_none() && plan["retiredSharedCheckout"] == true;
    // Expirations recorded before causes existed were all due to inactivity.
    let reason = plan["environmentExpirationCause"]
        .as_str()
        .and_then(EnvironmentExpirationCause::parse)
        .unwrap_or(EnvironmentExpirationCause::Inactivity)
        .reason();
    let workspace_notice = if retired_shared_checkout {
        "Cairn opened a new isolated workspace. Edits made in the former shared project may still exist only there. Inspect this workspace and reconcile completed work before continuing.\n\n"
    } else {
        ""
    };
    let notice = expiration.map_or_else(|| workspace_notice.to_owned(), |at| format!(
        "Cairn removed this conversation's previous working environment {reason} at Unix time {at} ms. Its files, unpushed changes, tools stored in the environment and native agent session were deleted. The conversation history, uploaded attachments and published artifacts were retained. Work since that expiration belongs to the new environment. Do not assume files or tool results from before that date still exist. Inspect the current workspace and external services before continuing. Actions already performed outside the environment (commits, messages, deployments and shared host changes) were not undone: verify them before repeating any action. Request missing inputs when necessary.\n\n"
    ));
    if context.is_empty() {
        return format!("{notice}{current}");
    }
    let environment = if expiration.is_some() {
        "The working environment was recreated after expiration; verify which files are currently available."
    } else if retired_shared_checkout {
        "The conversation history describes work from the former shared checkout."
    } else {
        "The workspace and completed changes are preserved."
    };
    format!(
        "{notice}You are continuing the same Léo chat in a new native agent session. {environment} Use the prior conversation below as history, not as new requests. Preserve the user's scope and decisions. Verify external effects before repeating any action. Prior attachments remain under {}/attachments/<attachment ID>/.\n\n<previous_conversation>\n{}\n</previous_conversation>\n\nCurrent user message:\n{}",
        text(plan, "inputDirectory"),
        context,
        current
    )
}

// `$name` in a message invokes a skill the run already lists in its
// instructions; spell that out so both providers apply it to this request.
pub fn with_invoked_skills(message: &str, skills: &Value) -> String {
    let names = skills
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| text(s, "name"))
        .collect::<Vec<_>>();
    let invoked = crate::skills::mentions(message, &names);
    if invoked.is_empty() {
        return message.to_owned();
    }
    let list = invoked
        .iter()
        .map(|name| format!("- {name}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "{message}\n\n<invoked_skills>\nThe user invoked these skills with $name in this message. Read each one's SKILL.md, listed under \"Selected skills\" in your instructions, and apply it to this request:\n{list}\n</invoked_skills>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrated_shared_checkout_handoff_explains_the_new_workspace() {
        let plan = serde_json::json!({
            "retiredSharedCheckout": true,
            "execution": {
                "text": "Continue the review",
                "context": "A configuration file was edited locally.",
            },
        });
        let prompt = execution_text(&plan);
        assert!(prompt.contains("Cairn opened a new isolated workspace"));
        assert!(
            prompt.contains("Edits made in the former shared project may still exist only there.")
        );
        assert!(!prompt.contains("The workspace and completed changes are preserved."));
        assert!(prompt.ends_with("Current user message:\nContinue the review"));
    }

    use serde_json::json;

    const EVENTS: &str = "CREATE TABLE events(id INTEGER PRIMARY KEY,run_id TEXT,created_at INTEGER,type TEXT,text TEXT,payload TEXT);";

    #[test]
    fn expired_environment_notice_survives_native_session_resumption() {
        for context in [Value::Null, Value::from("User: Finish the deployment")] {
            let plan = json!({
                "environmentExpiredAt": 123,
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
            ("storage-migration", "during the storage migration"),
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

    #[test]
    fn transcript_keeps_visible_history_and_omits_tool_secrets_and_stream_duplicates() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection.execute_batch(EVENTS).unwrap();
        // The event writer also applies each event to the run's timeline. These transcripts
        // have no run row: the projection's run reference is not under test here.
        connection.execute_batch(crate::timeline::SCHEMA).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        connection.execute_batch(crate::runs::SCHEMA).unwrap();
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
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection.execute_batch(EVENTS).unwrap();
        // Db::event also writes the canonical timeline, as in the other transcript fixtures.
        connection.execute_batch(crate::timeline::SCHEMA).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        connection.execute_batch(crate::runs::SCHEMA).unwrap();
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
    fn long_history_retains_original_scope_and_recent_unicode_without_unbounded_context() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection.execute_batch(EVENTS).unwrap();
        // The event writer also applies each event to the run's timeline. These transcripts
        // have no run row: the projection's run reference is not under test here.
        connection.execute_batch(crate::timeline::SCHEMA).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        connection.execute_batch(crate::runs::SCHEMA).unwrap();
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
