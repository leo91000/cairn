use crate::{
    error::{Error, Result},
    http::Input,
    service::Service,
};
use serde_json::{Value, json};
use std::sync::Arc;

type Route<'a> = (&'a str, &'a [&'a str]);

fn under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub async fn dispatch(s: &Arc<Service>, input: &Input) -> Result<Value> {
    crate::agent_access::authorize_request(s, input).await?;
    crate::native::policy::authorize_request(s, input).await?;
    let caller = input
        .identity
        .as_ref()
        .filter(|identity| identity.mcp_scopes.is_none())
        .map(|identity| identity.account_id.clone());
    crate::native::policy::CALLER
        .scope(caller, dispatch_inner(s, input))
        .await
}

async fn dispatch_inner(s: &Arc<Service>, input: &Input) -> Result<Value> {
    if input.method == "POST"
        && matches!(
            input.path.as_str(),
            "/api/secret-requests" | "/api/secret-references"
        )
    {
        let owner = input.identity.as_ref().is_some_and(|identity| {
            identity.role == crate::auth::InstallationRole::Owner && identity.mcp_scopes.is_none()
        });
        if !owner {
            return Err(Error::forbidden(
                "Private browser requests require the installation owner.",
            ));
        }
        let auth = crate::authorization::Authorization::default();
        return match input.path.as_str() {
            "/api/secret-references" => {
                Box::pin(crate::secret_handoff::references(
                    s,
                    input.body.clone(),
                    None,
                    auth,
                ))
                .await
            }
            _ if input.body["action"] == "list" => {
                crate::secret_handoff::manage(s, input.body.clone(), auth).await
            }
            _ => crate::secret_handoff::decide(s, input.body.clone()).await,
        };
    }
    if under(&input.path, "/api/nodes") {
        return crate::nodes::admin(s, input).await;
    }
    if under(&input.path, "/api/accounts") {
        return crate::capabilities::accounts::routes(s, input).await;
    }
    if under(&input.path, "/api/plugins") {
        return crate::plugins::routes(s, input).await;
    }
    if under(&input.path, "/api/mcps") {
        return crate::mcp_server::routes(s, input).await;
    }
    let segments = input
        .path
        .trim_start_matches("/api/")
        .split('/')
        .collect::<Vec<_>>();
    let route = (input.method.as_str(), segments.as_slice());
    if input.method == "POST" && input.path == cairn_protocol::provider_webhooks::DELIVERY_PATH {
        return crate::plugins::provider_webhooks::deliver(s, input).await;
    }
    if let ("GET", ["notification-recipients", chat, question]) = route {
        let recipients =
            crate::notifications::recipients(s, input.identity.as_ref(), chat, question).await?;
        return Ok(serde_json::to_value(recipients)?);
    }
    if let (method @ ("GET" | "PUT" | "DELETE"), ["chats", chat, "share"]) = route {
        let name = match method {
            "GET" => "get_chat_share",
            "PUT" => "set_chat_share",
            _ => "revoke_chat_share",
        };
        let mut args = if method == "PUT" {
            if !input.body.is_object() {
                return Err(Error::bad("Expected sharing options as an object."));
            }
            input.body.clone()
        } else {
            json!({})
        };
        args["chatId"] = (*chat).into();
        return crate::capabilities::chat_operation(name)
            .unwrap()
            .invoke(
                s,
                args,
                crate::capabilities::ResumeContext::http(input)?,
                None,
            )
            .await;
    }
    if let Some(result) = record_routes(s, input, route).await? {
        return Ok(result);
    }
    if let Some(result) = run_routes(s, input, route).await? {
        return Ok(result);
    }
    if let Some(result) = Box::pin(chat_routes(s, input, route)).await? {
        return Ok(result);
    }
    if let Some(result) = skill_routes(s, input, route).await? {
        return Ok(result);
    }
    if let Some(result) = settings_routes(s, input, route).await? {
        return Ok(result);
    }
    Err(Error::not_found("Not found"))
}

/// Agents, projects, tasks and their scheduling.
async fn record_routes(s: &Arc<Service>, input: &Input, route: Route<'_>) -> Result<Option<Value>> {
    let agent_command = match route {
        ("GET", ["agents", id, "plugin-grants"]) => {
            Some(("get_agent_plugin_grants", json!({ "agentId": id })))
        }
        ("PUT", ["agents", id, "plugin-grants"]) => {
            if input.body["agentId"] != *id {
                return Err(Error::bad("Agent identity does not match the path."));
            }
            Some(("replace_agent_plugin_grants", input.body.clone()))
        }
        ("GET", ["agents"]) => Some(("list_agents", json!({}))),
        ("GET", ["agents", id]) => Some(("get_agent", json!({ "agentId": id }))),
        ("POST", ["agents"]) => Some(("save_agent", input.body.clone())),
        ("PUT", ["agents", id]) | ("POST", ["agents", id, "preview"]) => {
            if input.body["agentId"] != *id {
                return Err(Error::bad("Agent identity does not match the path."));
            }
            Some((
                if route.0 == "PUT" {
                    "replace_agent"
                } else {
                    "preview_agent"
                },
                input.body.clone(),
            ))
        }
        ("POST", ["agents", id, "merge"]) => {
            if input.body["sourceId"] != *id {
                return Err(Error::bad("Agent identity does not match the path."));
            }
            Some(("merge_agents", input.body.clone()))
        }
        ("DELETE", ["agents", id]) => Some(("delete_agent", json!({ "agentId": id }))),
        ("GET", ["agent-avatars"]) => Some(("get_agent_avatar_configuration", json!({}))),
        ("GET", ["agents", id, "accounts"]) => {
            Some(("list_agent_accounts", json!({ "agentId": id })))
        }
        ("GET", ["agents", id, "browser-profile"]) => {
            Some(("get_agent_browser_profile", json!({ "agentId": id })))
        }
        ("DELETE", ["agents", id, "browser-profile"]) => {
            Some(("delete_agent_browser_profile", json!({ "agentId": id })))
        }
        ("POST", ["agents", id, "avatar", "upload"]) => {
            if input.body["agentId"] != *id {
                return Err(Error::bad("Agent identity does not match the path."));
            }
            Some(("set_agent_avatar", input.body.clone()))
        }
        ("POST", ["agents", id, "avatar", "generate"]) => {
            Some(("generate_agent_avatar", json!({ "agentId": id })))
        }
        _ => None,
    };
    if let Some((name, body)) = agent_command {
        let context = crate::capabilities::ResumeContext::http(input)?;
        if matches!(context, crate::capabilities::ResumeContext::Human(_))
            && input
                .identity
                .as_ref()
                .is_some_and(|identity| identity.role != crate::auth::InstallationRole::Owner)
            && matches!(
                name,
                "save_agent"
                    | "replace_agent"
                    | "replace_agent_plugin_grants"
                    | "merge_agents"
                    | "delete_agent"
            )
        {
            return Err(Error::forbidden(
                "Only the installation owner can manage agents in the apps.",
            ));
        }
        return Ok(Some(
            crate::capabilities::agent_operation(name)
                .expect("agent operation")
                .invoke(s, body, context)
                .await?,
        ));
    }
    // Giving and removing access to agents stays in the apps (ADR-0075).
    let account_access = match route {
        ("PUT", ["agents", id, "accounts", account]) => Some((true, *id, *account)),
        ("DELETE", ["agents", id, "accounts", account]) => Some((false, *id, *account)),
        _ => None,
    };
    if let Some((grant, agent, account)) = account_access {
        let agent = cairn_contracts::AgentId(
            uuid::Uuid::parse_str(agent).map_err(|_| Error::bad("Invalid agent identity."))?,
        );
        let identity = input.identity.as_ref();
        let output = if grant {
            s.grant_agent_account(identity, agent, account).await?
        } else {
            s.revoke_agent_account(identity, agent, account).await?
        };
        return Ok(Some(serde_json::to_value(output)?));
    }
    if let ("GET", ["usable-agents"]) = route {
        let identity = input
            .identity
            .clone()
            .ok_or_else(|| Error::unauthorized("A verified identity is required."))?;
        let agent_ids = crate::agent_access::usable_now(s, identity).await?;
        return Ok(Some(serde_json::to_value(
            cairn_contracts::UsableAgentsOutput { agent_ids },
        )?));
    }
    let project_command = match route {
        ("GET", ["projects"]) => Some(("list_projects", json!({}))),
        ("GET", ["projects", id]) => Some(("get_project", json!({ "projectId": id }))),
        ("POST", ["projects"]) => Some(("save_project", input.body.clone())),
        ("PUT", ["projects", id]) => {
            if input.body["projectId"] != *id {
                return Err(Error::bad("Project identity does not match the path."));
            }
            Some(("replace_project", input.body.clone()))
        }
        ("DELETE", ["projects", id]) => Some(("delete_project", json!({ "projectId": id }))),
        _ => None,
    };
    if let Some((name, body)) = project_command {
        let context = crate::capabilities::ResumeContext::http(input)?;
        let output = crate::capabilities::project_operation(name)
            .expect("project operation")
            .invoke(s, body, context)
            .await?;
        return Ok(Some(output));
    }
    if let Some(result) = rule_routes(s, input, route).await? {
        return Ok(Some(result));
    }
    let result = match route {
        ("POST", ["projects", "import"]) => {
            crate::capabilities::resource_operation("import_project")
                .unwrap()
                .invoke(
                    s,
                    input.body.clone(),
                    crate::capabilities::ResumeContext::http(input)?,
                )
                .await?
        }
        ("POST", ["task-authors", "refresh"]) => {
            s.synchronize_task_authors().await?;
            json!({ "updated": true })
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

async fn run_routes(s: &Arc<Service>, input: &Input, route: Route<'_>) -> Result<Option<Value>> {
    let result = match route {
        ("GET", ["chats", id, "history"]) => crate::live::history(s, id, input).await?,
        ("POST", ["chats", id, "activity"]) => crate::live::activity(s, id, input).await?,
        ("GET", ["chats", id, "opening"]) => crate::live::opening(s.clone(), id, input).await?,
        ("POST", ["chats", id, "event-content"]) => {
            crate::live::event_content(s, id, input).await?
        }
        ("POST", ["chats", id, "timeline-content"]) => crate::live::content(s, id, input).await?,
        ("GET", [provider, catalog @ ("models" | "model-availability")]) => {
            let provider = crate::provider::Provider::parse(provider)?;
            let availability_only = if *catalog == "model-availability" {
                Some(true)
            } else {
                input
                    .query
                    .get("availabilityOnly")
                    .map(|value| {
                        value
                            .parse::<bool>()
                            .map_err(|_| Error::bad("availabilityOnly: expected a boolean"))
                    })
                    .transpose()?
            };
            crate::capabilities::account_operation("list_models")
                .expect("registered model catalog")
                .invoke(
                    s,
                    json!({
                        "provider": provider,
                        "availabilityOnly": availability_only,
                    }),
                    crate::capabilities::ResumeContext::http(input)?,
                )
                .await?
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

/// Hook rules. Every member reaches them; the rule domain decides who may do what.
async fn rule_routes(s: &Arc<Service>, input: &Input, route: Route<'_>) -> Result<Option<Value>> {
    let query = |field: &str| {
        input
            .query
            .get(field)
            .map_or(Value::Null, |value| Value::String(value.clone()))
    };
    let same = |field: &str, id: &str| {
        if input.body[field] != *id {
            return Err(Error::bad("Rule identity does not match the path."));
        }
        Ok(input.body.clone())
    };
    let (name, body) = match route {
        ("GET", ["hook-rules"]) => (
            "list_hook_rules",
            json!({ "agentId": query("agentId"), "instanceId": query("instanceId") }),
        ),
        ("GET", ["hook-rules", "catalog"]) => (
            "get_hook_rule_catalog",
            json!({ "agentId": query("agentId") }),
        ),
        ("POST", ["hook-rules", "validate"]) => ("validate_hook_rule", input.body.clone()),
        ("POST", ["hook-rules", "try"]) => ("try_hook_rule", input.body.clone()),
        ("POST", ["hook-rules", "schedule", "preview"]) => ("preview_schedule", input.body.clone()),
        ("GET", ["hook-rules", "templates"]) => (
            "list_hook_rule_templates",
            json!({ "instanceId": query("instanceId") }),
        ),
        ("GET", ["hook-rules", "runs"]) => {
            let time = |field: &str| {
                let value = input.query.get(field).and_then(|value| value.parse().ok());
                value.ok_or_else(|| Error::bad("Give the period in Unix milliseconds."))
            };
            let (from, to): (i64, i64) = (time("from")?, time("to")?);
            (
                "list_hook_rule_runs",
                json!({ "from": from, "to": to, "ruleId": query("ruleId") }),
            )
        }
        ("POST", ["hook-rules", "templates", "install"]) => {
            ("install_hook_rule_template", input.body.clone())
        }
        ("POST", ["hook-rules"]) => ("create_hook_rule", input.body.clone()),
        ("GET", ["hook-rules", id]) => ("get_hook_rule", json!({ "ruleId": id })),
        ("GET", ["hook-rules", id, "versions"]) => (
            "list_hook_rule_versions",
            json!({ "ruleId": id, "cursor": query("cursor") }),
        ),
        ("GET", ["hook-rules", id, "triggerings"]) => (
            "list_hook_rule_triggerings",
            json!({ "ruleId": id, "cursor": query("cursor") }),
        ),
        ("GET", ["hook-rule-triggerings", id]) => {
            ("get_hook_rule_triggering", json!({ "triggeringId": id }))
        }
        ("PUT", ["hook-rules", id]) => ("replace_hook_rule", same("ruleId", id)?),
        ("POST", ["hook-rules", id, "enabled"]) => ("set_hook_rule_enabled", same("ruleId", id)?),
        ("POST", ["hook-rules", id, "emergency-pause"]) => {
            ("set_hook_rule_emergency_pause", same("ruleId", id)?)
        }
        ("POST", ["hook-rules", id, "budget"]) => ("lift_hook_rule_budget", same("ruleId", id)?),
        ("POST", ["hook-rules", id, "run"]) => ("run_hook_rule", same("ruleId", id)?),
        ("POST", ["hook-rules", id, "duplicate"]) => ("duplicate_hook_rule", same("ruleId", id)?),
        ("DELETE", ["hook-rules", id]) => ("delete_hook_rule", json!({ "ruleId": id })),
        _ => return Ok(None),
    };
    let identity = input
        .identity
        .as_ref()
        .ok_or_else(|| Error::unauthorized("A verified identity is required."))?;
    let operation = crate::rules::rule_operation(name).expect("rule operation");
    Ok(Some(
        operation
            .invoke_as(s, body, crate::rules::Actor::from_identity(identity))
            .await?,
    ))
}

/// Queued messages only, with answers to secret questions redacted.
/// `unread` is the caller's, as for the end-of-turn notification: unlike the list, it covers
/// conversations where the Fil asks for no attention.
async fn chat_detail(s: &Service, input: &Input, id: &str) -> Result<Value> {
    let chat_id = id.to_owned();
    let reader = input
        .identity
        .as_ref()
        .map(|identity| identity.account_id.clone());
    s.store
        .read(move |db| {
            let mut detail = crate::chats::public_stream_detail(db, &chat_id, true)?;
            detail["unread"] = crate::reads::Reads::load_for(db, reader.as_deref())?
                .turn_unread(db, &mut detail)?
                .into();
            Ok(detail)
        })
        .await
}

async fn chat_command(s: &Arc<Service>, input: &Input, name: &str, args: Value) -> Result<Value> {
    let member_account = crate::capabilities::member_account(input.identity.as_ref());
    crate::capabilities::chat_operation(name)
        .expect("registered conversation command")
        .invoke(
            s,
            args,
            crate::capabilities::ResumeContext::http(input)?,
            member_account,
        )
        .await
}

fn guarded_resume_input(input: &Value, id: &str) -> Result<Value> {
    let mut args = if input.is_null() {
        json!({})
    } else {
        input.clone()
    };
    let Some(fields) = args.as_object_mut() else {
        return Err(Error::bad("Resume input must be an object."));
    };
    if fields
        .get("chatId")
        .is_some_and(|requested| requested.as_str() != Some(id))
    {
        return Err(Error::conflict(
            "Resume chatId must match the conversation in the request path.",
        ));
    }
    fields.insert("chatId".into(), id.into());
    Ok(args)
}

async fn chat_routes(s: &Arc<Service>, input: &Input, route: Route<'_>) -> Result<Option<Value>> {
    let confirmed = input.body["confirm"] == true;
    let result = match route {
        ("POST", ["chats", "search"]) => {
            chat_command(s, input, "search_chats", input.body.clone()).await?
        }
        ("GET", ["chats"]) => {
            if input.query.contains_key("view") {
                return Err(Error::bad(
                    "Conversation lists contain only active conversations.",
                ));
            }
            s.active_chat_list(crate::reads::account(input)?)
                .await?
                .into()
        }
        ("DELETE", ["chats", id]) => {
            chat_command(
                s,
                input,
                "delete_chat",
                json!({ "chatId": id, "confirm": confirmed }),
            )
            .await?
        }
        ("POST", ["chats", id, "resume"]) => {
            chat_command(
                s,
                input,
                "resume_chat",
                guarded_resume_input(&input.body, id)?,
            )
            .await?
        }
        ("POST", ["chats", id, "fork"]) => {
            let mut args = input.body.clone();
            if !args.is_object() {
                return Err(Error::bad("Expected a fork request."));
            }
            args["chatId"] = (*id).into();
            chat_command(s, input, "fork_chat", args).await?
        }
        ("POST", ["chats", id, "compact"]) => {
            chat_command(s, input, "compact_chat", json!({ "chatId": id })).await?
        }
        ("GET", ["github-links"]) => {
            let number = input
                .query
                .get("number")
                .map(|value| value.parse::<i32>())
                .transpose()
                .map_err(|_| Error::bad("Invalid GitHub number."))?;
            let alerts = input
                .query
                .get("alertsOnly")
                .map(|value| value.parse::<bool>())
                .transpose()
                .map_err(|_| Error::bad("Invalid alerts filter."))?;
            chat_command(
                s,
                input,
                "list_github_links",
                json!({
                    "chatId": input.query.get("chatId"),
                    "repository": input.query.get("repository"),
                    "number": number,
                    "alertsOnly": alerts,
                }),
            )
            .await?
        }
        ("POST", ["chats", id, "github-links"]) => {
            chat_command(
                s,
                input,
                "update_github_links",
                guarded_resume_input(&input.body, id)?,
            )
            .await?
        }
        ("POST", ["chats", id, "followups"]) => {
            let mut args = input.body.clone();
            if !args.is_object() {
                return Err(Error::bad("Expected a scheduled message."));
            }
            args["chatId"] = (*id).into();
            chat_command(s, input, "update_chat_followup", args).await?
        }
        ("POST", ["chats", id, "goal"]) => {
            chat_command(
                s,
                input,
                "update_chat_goal",
                json!({ "chatId": id, "action": input.body["action"] }),
            )
            .await?
        }
        ("POST", ["chats", id, "pause"]) => {
            chat_command(
                s,
                input,
                "set_chat_paused",
                json!({ "chatId": id, "paused": input.body["paused"] }),
            )
            .await?
        }
        ("POST", ["chats", id, "stop"]) => {
            chat_command(s, input, "stop_chat", json!({ "chatId": id })).await?
        }
        ("POST", ["chats", id, "wait", "resume"]) => {
            chat_command(
                s,
                input,
                "resume_chat_wait",
                guarded_resume_input(&input.body, id)?,
            )
            .await?
        }
        ("POST", ["chats", "comparison", "preview"]) => {
            chat_command(s, input, "preview_model_comparison", input.body.clone()).await?
        }
        ("POST", ["chats", "comparison"]) => {
            chat_command(s, input, "start_model_comparison", input.body.clone()).await?
        }
        ("GET", ["chats", id, "comparison"]) => {
            chat_command(s, input, "get_model_comparison", json!({ "chatId": id })).await?
        }
        ("POST", ["chats", id, "comparison"]) => {
            chat_command(
                s,
                input,
                "update_model_comparison",
                guarded_resume_input(&input.body, id)?,
            )
            .await?
        }
        ("POST", ["chats"]) => chat_command(s, input, "create_chat", input.body.clone()).await?,
        ("PUT", ["chats", id]) => {
            let mut args = input.body.clone();
            args["chatId"] = (*id).into();
            chat_command(s, input, "rename_chat", args).await?
        }
        ("GET", ["chats", id]) => chat_detail(s, input, id).await?,
        ("GET", ["chats", id, "coding-agent"]) => {
            chat_command(
                s,
                input,
                "get_chat_coding_agent_options",
                json!({ "chatId": id }),
            )
            .await?
        }
        ("POST", ["chats", id, "coding-agent"]) => {
            let mut args = input.body.clone();
            args["chatId"] = (*id).into();
            chat_command(s, input, "switch_chat_coding_agent", args).await?
        }
        ("POST", ["chats", id, "messages"]) => {
            let message = input.body.get("message").unwrap_or(&input.body);
            chat_command(
                s,
                input,
                "send_chat_message",
                json!({ "chatId": id, "message": message }),
            )
            .await?
        }
        ("PUT", ["chats", id, "messages", message_id]) => {
            let mut message = input.body.get("message").unwrap_or(&input.body).clone();
            // The existing UI editor submits a displayed message; only command settings
            // enter the shared typed editor, with the path supplying its identity.
            if let Some(fields) = message.as_object_mut() {
                fields.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "text"
                            | "allowSensitiveText"
                            | "attachmentIds"
                            | "mode"
                            | "provider"
                            | "model"
                            | "reasoning"
                            | "speed"
                            | "plan"
                    )
                });
            }
            chat_command(
                s,
                input,
                "edit_chat_message",
                json!({ "chatId": id, "messageId": message_id, "message": message }),
            )
            .await?
        }
        ("POST", ["chats", id, "messages", message, "resolve"]) => {
            chat_command(
                s,
                input,
                "resolve_chat_delivery",
                json!({ "chatId": id, "messageId": message, "resend": input.body["resend"] }),
            )
            .await?
        }
        ("DELETE", ["chats", id, "messages", message]) => {
            chat_command(
                s,
                input,
                "delete_chat_message",
                json!({ "chatId": id, "messageId": message }),
            )
            .await?
        }
        ("POST", ["chats", id, "questions", question, "cancel"]) => {
            chat_command(
                s,
                input,
                "cancel_chat_question",
                json!({"chatId":id,"questionId":question}),
            )
            .await?
        }
        ("POST", ["chats", id, "questions", question, "answer"]) => {
            chat_command(
                s,
                input,
                "answer_chat_question",
                json!({"chatId":id,"questionId":question,"answer":input.body}),
            )
            .await?
        }
        ("POST", ["chats", id, "review"]) => {
            let args = guarded_resume_input(&input.body, id)?;
            let name = match args["action"].as_str() {
                Some("send") => "send_chat_review",
                Some("draft" | "remove" | "mark") => "update_chat_review",
                _ => "read_chat_review",
            };
            chat_command(s, input, name, args).await?
        }
        ("POST", ["chats", id, "side-questions"]) => {
            chat_command(
                s,
                input,
                "ask_chat_side_question",
                json!({ "chatId": id, "question": input.body }),
            )
            .await?
        }
        ("POST", ["chats", id, "side-questions", question, "cancel"]) => {
            chat_command(
                s,
                input,
                "cancel_chat_side_question",
                json!({ "chatId": id, "sideQuestionId": question }),
            )
            .await?
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

async fn skill_routes(s: &Arc<Service>, input: &Input, route: Route<'_>) -> Result<Option<Value>> {
    let command = match route {
        ("GET", ["skills"]) => Some(("list_skills", json!({ "scope": input.query.get("scope") }))),
        ("POST", ["skills", "import"]) => Some(("import_skill", input.body.clone())),
        ("POST", ["skills", "stage"]) => Some(("stage_skill_upload", input.body.clone())),
        ("POST", ["skills", scope, "import"]) => {
            Some(("import_skill", skill_body(input, scope, None)?))
        }
        ("PUT", ["skills", scope, name]) => {
            Some(("save_skill", skill_body(input, scope, Some(name))?))
        }
        ("DELETE", ["skills", scope, name]) => {
            Some(("delete_skill", json!({"scope": scope, "name": name})))
        }
        ("GET", ["skills", scope, name, "bundle"]) => {
            Some(("read_skill", json!({"scope": scope, "name": name})))
        }
        ("POST", ["skills", scope, name, "bundle"]) => {
            Some(("edit_skill_files", skill_body(input, scope, Some(name))?))
        }
        ("GET", ["skills", scope, name, "file"]) => Some((
            "read_skill",
            json!({"scope": scope, "name": name, "path": input.query.get("path").ok_or_else(|| Error::bad("Choose a file path."))?}),
        )),
        ("GET", ["skills", scope, name, "archive"]) => Some((
            "export_skill_archive",
            json!({"scope": scope, "name": name, "offset": input.number("offset", 0, 0, i64::from(u32::MAX))?, "revision": input.query.get("revision")}),
        )),
        ("GET", ["skills", scope, name, "source"]) => Some((
            "get_skill_source_status",
            json!({"scope": scope, "name": name}),
        )),
        ("POST", ["skills", scope, name, "source", "update"]) => {
            Some(("update_skill_source", skill_body(input, scope, Some(name))?))
        }
        ("DELETE", ["skills", scope, name, "source"]) => {
            Some(("forget_skill_source", json!({"scope": scope, "name": name})))
        }
        _ => None,
    };
    let Some((name, body)) = command else {
        return Ok(None);
    };
    let result = crate::capabilities::resource_operation(name)
        .unwrap()
        .invoke(s, body, crate::capabilities::ResumeContext::http(input)?)
        .await?;
    Ok(Some(result))
}

fn skill_body(input: &Input, scope: &str, name: Option<&str>) -> Result<Value> {
    let mut body = input
        .body
        .as_object()
        .cloned()
        .ok_or_else(|| Error::bad("Expected an object."))?;
    for (field, expected) in [("scope", Some(scope)), ("name", name)] {
        if let Some(expected) = expected {
            if body.get(field).is_some_and(|actual| actual != expected) {
                return Err(Error::bad("Skill identity does not match the path."));
            }
            body.insert(field.into(), expected.into());
        }
    }
    Ok(Value::Object(body))
}

/// Installation settings and personal read state, through their registered capabilities.
async fn settings_routes(
    s: &Arc<Service>,
    input: &Input,
    route: Route<'_>,
) -> Result<Option<Value>> {
    let (name, body) = match route {
        ("POST", ["settings", "coding-agents", "read"]) => {
            ("get_coding_agent_configuration", input.body.clone())
        }
        ("POST", ["settings", "coding-agents", "preview"]) => {
            ("preview_coding_agent_configuration", input.body.clone())
        }
        ("PUT", ["settings", "coding-agents"]) => {
            ("save_coding_agent_configuration", input.body.clone())
        }
        ("GET", ["settings"]) => ("get_installation_settings", json!({})),
        ("GET", ["settings", "chat-plan"]) => ("get_chat_plan_settings", json!({})),
        ("PUT", ["settings", "chat-plan"]) => ("save_chat_plan_settings", input.body.clone()),
        ("GET", ["settings", "build-cache"]) => ("get_build_cache_settings", json!({})),
        ("PUT", ["settings", "build-cache"]) => ("save_build_cache_settings", input.body.clone()),
        ("GET", ["settings", "task-storage"]) => ("get_task_storage_limits", json!({})),
        ("PUT", ["settings", "task-storage"]) => ("save_task_storage_limits", input.body.clone()),
        ("GET", ["overview"]) => ("get_installation_overview", json!({})),
        ("GET", ["audit"]) => ("list_audit", json!({})),
        ("POST", ["reads"]) => ("mark_read", input.body.clone()),
        ("POST", ["chats", "organize"]) => ("organize_chats", input.body.clone()),
        ("POST", ["snoozes"]) => ("snooze_chat", input.body.clone()),
        ("GET", ["settings", "conversations"]) => {
            return Ok(Some(
                chat_command(s, input, "get_conversation_retention", json!({})).await?,
            ));
        }
        ("PUT", ["settings", "conversations"]) => {
            return Ok(Some(
                chat_command(s, input, "set_conversation_retention", input.body.clone()).await?,
            ));
        }
        _ => return Ok(None),
    };
    let context = crate::capabilities::ResumeContext::http(input)?;
    let result = match crate::capabilities::personal_operation(name) {
        Some(operation) => operation.invoke(s, body, context).await?,
        None => {
            crate::capabilities::settings_operation(name)
                .expect("registered settings capability")
                .invoke(s, body, context)
                .await?
        }
    };
    Ok(Some(result))
}
