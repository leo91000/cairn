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
        "description": "Report only work that ends blocked; a turn that ends without a blocked \
            report counts as completed. Call it before your final response with blocked, a precise \
            reason and concrete evidence when the user's current request cannot be delivered. A \
            successful process or local commit is not a delivered request when an authorized push, \
            CI check or release remains blocked. When clarification from the user is needed, call \
            cairn_workspace.ask_questions instead: pending questions already wait for the user. \
            waitingOn says who must act next: user (the person using Cairn, the default), \
            requester (the agent conversation that delegated this task, when it kept the remaining \
            steps for itself), or external (a CI run, a reviewer or another system that finishes on \
            its own). Use external only for work already underway that can finish without \
            intervention. Missing credentials, permissions or broken run access require repair by \
            the user or requester; they are not outside checks. If the work gets unblocked in the \
            same turn, report completed to clear the earlier blocked report; completed also \
            retires pending questions.",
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
