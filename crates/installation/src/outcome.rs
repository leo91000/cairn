//! Agent-reported delivery is distinct from successful process execution.
use crate::{
    config::now,
    error::{Error, Result},
    service::Service,
    validation::text,
};
use serde_json::{Value, json};

pub(crate) const DELEGATED_OUTCOME: &str = "For delegated work, finish without a blocked report \
    once you deliver what the requester asked for. Delivering a requested patch completes the \
    task even if the requester will integrate, test or push it. Use blocked with waitingOn \
    requester only when the requester must act before you can finish your assignment.";

pub fn tool() -> Value {
    let description = format!(
        "Report blocked only when you cannot finish your assigned work, including when a required \
         push, CI check or release fails. Give a precise reason and concrete evidence. \
         Ask the user with cairn_workspace.ask_questions and report blocked if you end the turn \
         still waiting for a required answer. Set waitingOn to user (default) for user action \
         or external for a check or review already in progress. {DELEGATED_OUTCOME} \
         A turn without a blocked report counts as completed. Report completed only to clear \
         a blocked report made earlier in this turn. It also retires pending questions."
    );

    json!({
        "name": "report_outcome",
        "description": description,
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
