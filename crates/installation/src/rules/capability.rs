use super::*;
use crate::capabilities::{ResumeContext, decode};
use serde_json::Value;

crate::capabilities::operations! {
    RuleOperation, RuleOperationId, RULE_OPERATIONS, rule_operation;
    ListHookRules = "list_hook_rules", "read" [outside], ListHookRulesInput => ListHookRulesOutput,
        "List every hook rule of the installation with its state, optionally those that use an agent or a plugin instance. Every member sees every rule. For the agenda, group rules with blocks as stopped, sort unblocked clock triggers by nextRun (Unix milliseconds, when known), and show other unblocked triggers as events. repeatedOverlap warns that the same conversation is still working after three consecutive overlaps. It does not stop scheduling. Check allowed before enabling or disabling.";
    GetHookRule = "get_hook_rule", "read" [outside], HookRuleInput => HookRule,
        "Read a hook rule including any repeatedOverlap warning, its hook, execution agent, JavaScript handler or tree of steps, limits, state and what the caller may do with it.";
    ListHookRuleVersions = "list_hook_rule_versions", "read" [outside], ListHookRuleVersionsInput => ListHookRuleVersionsOutput,
        "List a rule's immutable versions, newest first, with who saved each one, from where, in which conversation and with which native authority. Pass nextCursor as cursor to read older versions. For a very large single version, return nextCursor and just the fields you need from execute.";
    ListHookRuleTriggerings = "list_hook_rule_triggerings", "read", ListHookRuleTriggeringsInput => ListHookRuleTriggeringsOutput,
        "List a rule's triggerings, newest first, with a daily count of quiet events without actions or recorded overlaps. The overlap field marks a skipped launch or a working check followed by no action. Its conversationId requires access to both history details and the conversation. Every member sees their state; the event, actions and errors only its creator, the owner and members with access to its execution agent.";
    ListHookRuleRuns = "list_hook_rule_runs", "read" [outside], ListHookRuleRunsInput => ListHookRuleRunsOutput,
        "List what the rules ran and still have to run between two times (Unix milliseconds, at most 42 days apart), optionally for one rule: the state of every retained triggering, then the coming occurrences of the active clock rules. Every member sees them. latest is the newest run of each rule that was not skipped, whatever the period. An event that led to no action leaves no run, unless the rule skipped a launch because one of its conversations was still working: that run has skipped set. runsTruncated names the rules whose runs of the period may be missing, because Cairn keeps the 200 newest triggerings of each rule; upcomingTruncated, those with more occurrences than the 200 returned. Read an event, its actions and its error with get_hook_rule_triggering.";
    GetHookRuleTriggering = "get_hook_rule_triggering", "read", HookRuleTriggeringInput => HookRuleTriggering,
        "Read one triggering including its overlap with a working conversation and, for those who may see them, its event payload, each action's input, result and error.";
    GetHookRuleCatalog = "get_hook_rule_catalog", "read" [outside], GetHookRuleCatalogInput => HookRuleCatalog,
        "What a rule may use: hooks with payload schemas, plugin tools with input schemas, action kinds, conditions, operators, Cairn CEL functions, variables, designatable agents and limits.";
    ValidateHookRule = "validate_hook_rule", "read" [outside], ValidateHookRuleInput => ValidateHookRuleOutput,
        "Validate without writing or performing actions. Pass definition with name, trigger, executionAgentId, limits, handler: {tools: [{instanceId, tool}], startAgentId?, projectId?}, steps: [], code: an async JavaScript body run per event with payload, event, values, now. Await cairn.startAgent({prompt,key?,author?,ifBound?,deduplicationKey?,unlessRuleWorking?}), cairn.callTool(instanceId,tool,input), cairn.storeValue(name,value,key?), cairn.ruleConversationWorking(), cairn.valueEquals(name,expected), cairn.wait(seconds), cairn.steerConversation(key,message), cairn.answerQuestion(key,answer), cairn.cancelConversation(key). Check problems and pass the returned definition to create_hook_rule or replace_hook_rule. Top-level code alone is the legacy builder.";
    TryHookRule = "try_hook_rule", "read", TryHookRuleInput => TryHookRuleOutput,
        "Show what a rule definition would do with up to 20 events, without performing any action: the latest events its source sent in the last seven days, those that led the creator's rules to act (every rule, for a definition without ruleId through cairn_installation), or the next occurrences of a schedule. Each trial lists the actions the rule would run with their evaluated inputs, supposing each succeeds, up to the point where the real result of one decides what follows (continues). Conversations, quotas and remembered values are read as they are now; hourly limits and tool refusals are not simulated. Pass the definition validate_hook_rule returned. Its events count as content of others: through cairn_installation, save the rule disabled first if this conversation must write it.";
    PreviewSchedule = "preview_schedule", "read" [outside], SchedulePreviewInput => SchedulePreviewOutput,
        "Preview the next scheduled occurrences of a 5-field cron expression in an IANA timezone.";
    CreateHookRule = "create_hook_rule", "manage" [outside], CreateHookRuleInput => HookRule,
        "Create a hook rule for the account that authorized this connection. Use the clock trigger and a startAgent action to schedule an agent. Use ruleConversationWorking, or the unlessRuleWorking option of startAgent, to skip launches while the previous conversation works. creationId makes retries return the same rule. Installation agents create rules only for the person of a conversation that this person alone wrote, never in delegated or rule-started conversations.";
    ReplaceHookRule = "replace_hook_rule", "manage" [outside], ReplaceHookRuleInput => HookRule,
        "Save a new version of a rule at its current revision. A triggering keeps the version it started with. An installation agent on the initial turn of a clock rule may refresh only its own fixed startAgent prompt once. Keep the entire definition identical except the literal prompt text (structured action or plain JavaScript template literal, inline or in a helper). Other edits require the creator.";
    SetHookRuleEnabled = "set_hook_rule_enabled", "manage" [outside], SetHookRuleEnabledInput => HookRule,
        "Enable or disable a rule. Only its creator does; disabling stops its triggerings in progress.";
    SetHookRuleEmergencyPause = "set_hook_rule_emergency_pause", "manage" [outside], SetHookRuleEmergencyPauseInput => HookRule,
        "Pause or resume any rule in an emergency. Only the installation owner does; pausing stops its triggerings in progress.";
    LiftHookRuleBudget = "lift_hook_rule_budget", "manage" [outside], HookRuleInput => HookRule,
        "Resume a rule suspended for exceeding an hourly cap. Its creator or the installation owner does.";
    RunHookRule = "run_hook_rule", "run" [outside], HookRuleInput => HookRuleTriggering,
        "Trigger a clock hook rule immediately without waiting for its next scheduled occurrence. Only its creator does.";
    DuplicateHookRule = "duplicate_hook_rule", "manage" [outside], DuplicateHookRuleInput => HookRule,
        "Copy a rule for yourself, with access to every agent it uses. The copy starts disabled.";
    ListHookRuleTemplates = "list_hook_rule_templates", "read" [outside], ListHookRuleTemplatesInput => ListHookRuleTemplatesOutput,
        "List the rule templates plugins declare, for the instances on which an agent the caller may use holds a grant: each with its parameters and its rules, which use the instance they are installed from.";
    InstallHookRuleTemplate = "install_hook_rule_template", "manage" [outside], InstallHookRuleTemplateInput => InstallHookRuleTemplateOutput,
        "Install a plugin's rule template from one of its instances: check the parameters, then create its rules, all or none, as ordinary rules owned by the installer, with no link to the template. creationId makes retries return the same rules. Each rule carries its warnings. Installation agents follow the limits of create_hook_rule.";
    DeleteHookRule = "delete_hook_rule", "manage" [outside], HookRuleInput => DeleteHookRuleOutput,
        "Delete a rule and stop its triggerings in progress. Its creator or the installation owner does.";
}

impl RuleOperation {
    fn annotations(&self) -> Value {
        serde_json::json!({
            "readOnlyHint": self.scope == "read",
            "destructiveHint": self.scope != "read",
            "openWorldHint": false,
        })
    }

    /// The public MCP and `cairn_installation`. The apps call [`Self::invoke_as`] with
    /// the person's identity.
    pub(crate) async fn invoke(
        &self,
        s: &Service,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        let actor = match context {
            ResumeContext::Human(account) => Actor::Person(InstallationIdentity::trusted(
                InstallationRole::Owner,
                &account,
            )),
            ResumeContext::Public(scopes, _) => Actor::Public(scopes, None),
            ResumeContext::Installation(bearer) => {
                let authorize =
                    crate::installation_mcp::management_authorization(s, Some(&bearer)).await?;
                Actor::Installation(bearer, authorize)
            }
        };
        self.invoke_as(s, input, actor).await
    }

    pub(crate) async fn invoke_as(&self, s: &Service, input: Value, actor: Actor) -> Result<Value> {
        Ok(match self.id {
            RuleOperationId::ListHookRules => {
                serde_json::to_value(list(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::GetHookRule => {
                serde_json::to_value(get(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::ListHookRuleVersions => {
                serde_json::to_value(versions(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::GetHookRuleCatalog => {
                serde_json::to_value(catalog(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::ListHookRuleTriggerings => {
                serde_json::to_value(triggerings(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::ListHookRuleRuns => {
                serde_json::to_value(runs(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::GetHookRuleTriggering => {
                serde_json::to_value(triggering(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::ValidateHookRule => {
                serde_json::to_value(validate(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::TryHookRule => {
                serde_json::to_value(try_rule(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::PreviewSchedule => {
                serde_json::to_value(preview_schedule(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::CreateHookRule => {
                serde_json::to_value(create(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::ReplaceHookRule => {
                serde_json::to_value(replace(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::SetHookRuleEnabled => {
                serde_json::to_value(set_enabled(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::SetHookRuleEmergencyPause => {
                serde_json::to_value(set_emergency_pause(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::LiftHookRuleBudget => {
                serde_json::to_value(lift_budget(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::RunHookRule => {
                serde_json::to_value(run_now(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::DuplicateHookRule => {
                serde_json::to_value(duplicate(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::ListHookRuleTemplates => {
                serde_json::to_value(list_templates(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::InstallHookRuleTemplate => {
                serde_json::to_value(install_template(s, decode(input)?, actor).await?)?
            }
            RuleOperationId::DeleteHookRule => {
                delete(s, decode(input)?, actor).await?;
                serde_json::to_value(DeleteHookRuleOutput { deleted: true })?
            }
        })
    }
}
