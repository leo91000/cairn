//! Opt-in installation tools for an agent, using its revocable execution grant.
//! The owner delegates the complete public MCP management catalogue.
use crate::{
    error::{Error, Result},
    mcp_server::empty_listing,
    mcps::grant_key,
    run_status::RunStatus,
    service::{Service, allowed, covers, policy},
    store::Db,
    validation::text,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) async fn authorize(s: &Service, bearer: &str) -> Result<Value> {
    authorize_with_authority(s, bearer)
        .await
        .map(|(run, _)| run)
}

/// Retain both the execution token and semantic delegation proof across effects.
pub(crate) async fn authorize_with_authority(
    s: &Service,
    bearer: &str,
) -> Result<(Value, crate::capabilities::plugin_packages::Authority)> {
    let caller = bearer.to_owned();
    let token = caller.clone();
    let read_token = caller.clone();
    let run = s
        .store
        .read(move |db| authorize_in(db, &read_token))
        .await?;
    let authority = crate::capabilities::plugin_packages::Authority::for_execution(&run)
        .with_guard(move |db| authorize_in(db, &token).map(|_| ()));
    let mut authority = crate::delegation::authorize_async_with(s, &run, authority).await?;
    authority.bearer = Some(caller);
    Ok((run, authority))
}

pub(crate) fn authorize_in(db: &Db<'_>, bearer: &str) -> Result<Value> {
    let denied = || Error::unauthorized("Installation access expired or was revoked.");
    let grant = db.mcp_run_grant(&grant_key(bearer))?.ok_or_else(denied)?;
    let run = db.run(&grant.run_id)?.ok_or_else(denied)?;
    if !grant.installation
        || grant.message_id.as_deref() != crate::waits::execution_id(&run).as_str()
        || run["status"] != RunStatus::Running
        || !run["cancelRequestedAt"].is_null()
    {
        return Err(denied());
    }
    let agent = &run["snapshot"]["agent"];
    let current = db.agent_snapshot(text(agent, "id"))?.ok_or_else(denied)?;
    if policy(agent)["installation"] != true || !agent_allowed(&current, agent) {
        return Err(Error::forbidden("Agent permissions were reduced."));
    }
    crate::delegation::authorize_run(db, &run)?;
    Ok(run)
}

/// Operations that return no content of another conversation, run or task. Any other
/// operation, including one added later, reaches the caller's conversation unless it
/// only targets that conversation or its run.
const OUTSIDE_CONVERSATIONS: &[&str] = &[
    "preview_interactive_reply",
    // Hook rules
    "list_hook_rules",
    "get_hook_rule",
    "list_hook_rule_versions",
    "get_hook_rule_catalog",
    "list_hook_rule_templates",
    "validate_hook_rule",
    "preview_schedule",
    "create_hook_rule",
    "install_hook_rule_template",
    "replace_hook_rule",
    "set_hook_rule_enabled",
    "set_hook_rule_emergency_pause",
    "lift_hook_rule_budget",
    "run_hook_rule",
    "duplicate_hook_rule",
    "delete_hook_rule",
    // Agents
    "list_agents",
    "get_agent",
    "get_agent_plugin_grants",
    "replace_agent_plugin_grants",
    "save_agent",
    "replace_agent",
    "preview_agent",
    "merge_agents",
    "delete_agent",
    "set_agent_avatar",
    "generate_agent_avatar",
    "get_agent_avatar_configuration",
    "list_agent_accounts",
    "create_chat",
    // Projects and skills
    "list_projects",
    "get_project",
    "save_project",
    "replace_project",
    "delete_project",
    "import_project",
    "list_source_projects",
    "list_skills",
    "read_skill",
    "save_skill",
    "edit_skill_files",
    "stage_skill_upload",
    "import_skill",
    "delete_skill",
    "export_skill_archive",
    "get_skill_source_status",
    "update_skill_source",
    "forget_skill_source",
    // Models, accounts and settings
    "list_models",
    "list_coding_agent_accounts",
    "get_coding_agent_account_sign_in",
    "list_coding_agent_account_providers",
    "replace_coding_agent_account",
    "order_coding_agent_accounts",
    "refresh_coding_agent_accounts",
    "connect_coding_agent_account",
    "reconnect_coding_agent_account",
    "replace_coding_agent_account_key",
    "submit_coding_agent_account_code",
    "cancel_coding_agent_account_sign_in",
    "delete_coding_agent_account",
    "get_installation_settings",
    "get_coding_agent_configuration",
    "preview_coding_agent_configuration",
    "save_coding_agent_configuration",
    "get_storage_settings",
    "save_storage_settings",
    "check_storage",
    "get_task_storage_limits",
    "save_task_storage_limits",
    "get_chat_plan_settings",
    "save_chat_plan_settings",
    "get_conversation_retention",
    "set_conversation_retention",
    // MCP connections and plugins
    "list_mcps",
    "create_mcp",
    "update_mcp",
    "probe_mcp",
    "test_mcp",
    "disconnect_mcp",
    "delete_mcp",
    "begin_mcp_connection",
    "mcp_connection_status",
    "cancel_mcp_connection",
    "manage_plugin",
    "list_plugins",
    "list_plugin_resources",
    "resolve_plugin_resource",
    "install_plugin_package",
    "approve_plugin_package",
    "activate_plugin_package",
    "delete_plugin_package",
    "list_plugin_programs",
    "prepare_plugin_program",
    "get_plugin_operation",
    "get_plugin_resource_operation",
    "cancel_plugin_operation",
    // Nodes
    "list_nodes",
    "list_native_callers",
    "create_node_enrollment",
    "update_node",
    "change_native_node_mode",
    "update_node_storage",
    "delete_stale_disks",
    "get_stale_disk_cleanup",
    "revoke_node",
];

/// Reading another conversation, run or task through these tools (a delegated task's
/// report included) is an agent entry in the caller's own conversation (ADR-0075): that
/// content now reaches it.
pub(crate) async fn record_reading(
    s: &Service,
    run: &Value,
    name: &str,
    args: &Value,
) -> Result<()> {
    if OUTSIDE_CONVERSATIONS.contains(&name) {
        return Ok(());
    }
    let unattested_side_questions = matches!(
        name,
        "list_chat_side_questions"
            | "ask_chat_side_question"
            | "cancel_chat_side_question"
            // Shared views, comments and decisions come from other people.
            | "read_reply_workspace"
            | "manage_reply_workspace"
    );
    if matches!(name, "read_reply_workspace" | "manage_reply_workspace") {
        match args["args"]["op"].as_str() {
            // Views, comments and decisions of the notebook.
            Some(
                "list" | "save" | "delete" | "comment" | "resolve" | "decide" | "publish"
                | "revoke",
            ) => {}
            // The guide and policy are installation text. Other operations record
            // their read of the chat themselves, as `get_chat` would.
            _ => return Ok(()),
        }
    }
    let run_id = text(run, "chatId").to_owned();
    let chat = args["chatId"].as_str().map(str::to_owned);
    s.store
        .transaction(move |db| {
            let Some(own) = db.conversation(&run_id)? else {
                return Ok(());
            };
            // Side questions have no writer attestation, even in this conversation.
            // Listing, cancellation and idempotent asks can return retained text or
            // answers from another person or an agent.
            let only_own =
                !unattested_side_questions && chat.as_ref().is_some_and(|chat| *chat == own.id);
            if !only_own {
                crate::conversation_writers::record_entry(
                    db,
                    &own.id,
                    &crate::conversation_writers::EntryWriter::Agent,
                )?;
            }
            Ok(())
        })
        .await
}

/// Reducing the calling agent's permissions invalidates its active grant.
pub(crate) fn agent_allowed(caller: &Value, target: &Value) -> bool {
    if caller["id"] != target["id"] {
        return false;
    }
    let current = policy(caller);
    let target_access = policy(target);
    let nodes = current["nodes"].is_null()
        || target_access["nodes"].as_array().is_some_and(|nodes| {
            nodes
                .iter()
                .all(|node| allowed(&current["nodes"], node.as_str().unwrap_or("")))
        });
    covers(caller, target) && nodes
}

/// Authorization for management effects after asynchronous preparation.
pub(crate) async fn management_authorization(
    s: &Service,
    bearer: Option<&str>,
) -> Result<crate::authorization::Authorization> {
    match bearer {
        Some(bearer) => {
            let (_, authority) = authorize_with_authority(s, bearer).await?;
            Ok(crate::authorization::Authorization::installation_management(s, authority, bearer))
        }
        None => Ok(crate::authorization::Authorization::default()),
    }
}

pub(crate) async fn rpc(
    s: &Arc<Service>,
    bearer: &str,
    method: &str,
    params: &Value,
) -> Result<Value> {
    authorize(s, bearer).await?;
    if let Some(listing) = empty_listing(method) {
        return Ok(listing);
    }
    match method {
        "tools/list" => {
            let tools: Vec<_> = crate::mcp_server::catalog()
                .into_iter()
                .map(|mut tool| {
                    tool.as_object_mut().unwrap().remove("_meta");
                    tool
                })
                .collect();
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            crate::mcp_server::code_mode::call(
                s,
                crate::mcp_server::code_mode::Authorization::Installation(bearer.to_owned()),
                text(params, "name"),
                params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            )
            .await
        }
        _ => Err(Error::not_found("Method not found")),
    }
}

/// A plan turn exposes only operations whose delegated MCP scope is `read`.
fn has_read_scope(operation: &Value) -> bool {
    operation["_meta"]["securitySchemes"]
        .as_array()
        .is_some_and(|schemes| {
            schemes.iter().any(|scheme| {
                let scopes = scheme["scopes"].as_array();
                scheme["type"] == "oauth2"
                    && scopes.is_some_and(|scopes| {
                        scopes.len() == 1 && scopes[0].as_str() == Some("read")
                    })
            })
        })
}

pub(super) fn allowed_in_turn(run: &Value, operation: &Value) -> bool {
    !crate::chats::planning(run) || has_read_scope(operation)
}

/// Apply execution defaults to the returned page only. The shared catalogue
/// must never acquire a caller's agent id or lose public authorization metadata.
pub(super) fn describe(run: &Value, tool: &mut Value) {
    tool.as_object_mut().unwrap().remove("_meta");
    if tool["name"] == "create_chat" {
        tool["inputSchema"]["properties"]["agentId"]["default"] =
            run["snapshot"]["agent"]["id"].clone();
    }
}

pub(crate) async fn operation(
    s: &Arc<Service>,
    bearer: &str,
    name: &str,
    mut args: Value,
) -> Result<Value> {
    let run = authorize(s, bearer).await?;
    let operations = crate::mcp_server::operations();
    let Some(operation) = operations.iter().find(|tool| text(tool, "name") == name) else {
        return Err(Error::not_found("Unknown operation"));
    };
    if !allowed_in_turn(&run, operation) {
        return Err(Error::forbidden(
            "Only read-scoped installation operations are available during a plan turn.",
        ));
    }
    record_reading(s, &run, name, &args).await?;
    if name == "create_chat"
        && let Some(input) = args.as_object_mut()
    {
        input
            .entry("agentId")
            .or_insert_with(|| run["snapshot"]["agent"]["id"].clone());
    }

    let context = crate::capabilities::ResumeContext::Installation(bearer.to_owned());
    let call = crate::mcp_server::operation(s, context, name, args);
    if crate::capabilities::node_operation(name).is_some() {
        return crate::native::policy::PARENT
            .scope(text(&run, "chatId").to_owned(), Box::pin(call))
            .await;
    }
    call.await
}

pub(crate) async fn invoke(
    s: &Arc<Service>,
    bearer: &str,
    name: &str,
    args: Value,
) -> Result<Value> {
    let run = authorize(s, bearer).await?;
    crate::native::policy::PARENT
        .scope(
            text(&run, "chatId").to_owned(),
            crate::mcp_server::invoke(s, name, args, Some(bearer)),
        )
        .await
}
