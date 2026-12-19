//! Agent-reported delivery is distinct from successful process execution.
use crate::{
    config::now,
    error::{Error, Result},
    service::Service,
    validation::text,
};
use serde_json::{Value, json};

pub fn tool() -> Value {
    json!({
        "name": "report_outcome",
        "description": "Report blocked work: a turn without a blocked report counts as completed. \
            Work is blocked when the request cannot be delivered, including an authorized push, \
            CI check or release that did not succeed. Give a precise reason and concrete evidence. \
            Ask the user with cairn_workspace.ask_questions; when the turn ends still waiting for \
            an answer, also report blocked. \
            waitingOn names who acts next: user (default), requester (the delegating conversation \
            kept the remaining steps) or external (a check or reviewer already underway that \
            finishes on its own). Missing credentials, permissions or run access need the user or \
            requester. Report completed only to clear a blocked report made earlier in this turn; \
            it also retires pending questions.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "status": {
                    "type": "string",
                    "enum": ["completed", "blocked"]
                },
                "reason": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 4000
                },
                "waitingOn": {
                    "type": "string",
                    "enum": ["user", "requester", "external"]
                },
                "evidence": {
                    "type": "array",
                    "maxItems": 20,
                    "items": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 1000
                    }
                }
            },
            "required": ["status", "reason", "evidence"],
            "additionalProperties": false
        }
    })
}

pub async fn report(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    let schema = tool()["inputSchema"].clone();
    if !jsonschema::is_valid(&schema, input) || text(input, "reason").trim().is_empty() {
        return Err(Error::bad(
            "Provide a valid outcome, a concrete reason and evidence.",
        ));
    }
    let mut outcome = crate::run_output::payload(input, &[]);
    // Completed work waits on nobody.
    if outcome["status"] == "completed"
        && let Some(fields) = outcome.as_object_mut()
    {
        fields.remove("waitingOn");
    }
    outcome["reportedAt"] = now().into();
    let bearer = bearer.to_owned();
    s.store
        .write(move |db| {
            // Authorize and write in the same transaction; a report from an expired
            // attempt cannot overwrite the next user message's outcome.
            let run = crate::project_workspaces::authorize_in(db, &bearer)?;
            outcome["messageId"] = crate::waits::execution_id(&run).clone();
            db.update_run_boundary(
                text(&run, "chatId"),
                &json!({
                    "outcome": outcome
                }),
            )?;
            Ok(outcome)
        })
        .await
}
