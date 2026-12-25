use super::*;
use crate::capabilities::ResumeContext;
use serde_json::Value;

crate::capabilities::operations! {
    RuleOperation, RULE_OPERATIONS, rule_operation;
    "list_hook_rules", "read", ListHookRulesInput => ListHookRulesOutput,
        "List every hook rule of the installation with its state, optionally those that use an agent or a plugin instance. Every member sees every rule. For the agenda, group rules with blocks as stopped, sort unblocked clock triggers by nextRun (Unix milliseconds, when known), and show other unblocked triggers as events. repeatedOverlap warns that the same conversation is still working after three consecutive overlaps. It does not stop scheduling. Check allowed before enabling or disabling.";
    "get_hook_rule", "read", HookRuleInput => HookRule,
        "Read a hook rule including any repeatedOverlap warning, its hook, execution agent, JavaScript handler or tree of steps, limits, state and what the caller may do with it.";
    "list_hook_rule_versions", "read", ListHookRuleVersionsInput => ListHookRuleVersionsOutput,
        "List a rule's immutable versions, newest first, with who saved each one, from where, in which conversation and with which native authority. Pass nextCursor as cursor to read older versions. For a very large single version, return nextCursor and just the fields you need from execute.";
    "list_hook_rule_triggerings", "read", ListHookRuleTriggeringsInput => ListHookRuleTriggeringsOutput,
        "List a rule's triggerings, newest first, with a daily count of quiet events without actions or recorded overlaps. The overlap field marks a skipped launch or a working check followed by no action. Its conversationId requires access to both history details and the conversation. Every member sees their state; the event, actions and errors only its creator, the owner and members with access to its execution agent.";
    "list_hook_rule_runs", "read", ListHookRuleRunsInput => ListHookRuleRunsOutput,
        "List what the rules ran and still have to run between two times (Unix milliseconds, at most 42 days apart), optionally for one rule: the state of every retained triggering, then the coming occurrences of the active clock rules. Every member sees them. latest is the newest run of each rule that was not skipped, whatever the period. An event that led to no action leaves no run, unless the rule skipped a launch because one of its conversations was still working: that run has skipped set. runsTruncated names the rules whose runs of the period may be missing, because Cairn keeps the 200 newest triggerings of each rule; upcomingTruncated, those with more occurrences than the 200 returned. Read an event, its actions and its error with get_hook_rule_triggering.";
    "get_hook_rule_triggering", "read", HookRuleTriggeringInput => HookRuleTriggering,
        "Read one triggering including its overlap with a working conversation and, for those who may see them, its event payload, each action's input, result and error.";
    "get_hook_rule_catalog", "read", GetHookRuleCatalogInput => HookRuleCatalog,
        "What a rule may use: hooks with payload schemas, plugin tools with input schemas, action kinds, conditions, operators, Cairn CEL functions, variables, designatable agents and limits.";
    "validate_hook_rule", "read", ValidateHookRuleInput => ValidateHookRuleOutput,
        "Validate without writing or performing actions. Pass definition with name, trigger, executionAgentId, limits, handler: {tools: [{instanceId, tool}], startAgentId?, projectId?}, steps: [], code: an async JavaScript body run per event with payload, event, values, now. Await cairn.startAgent({prompt,key?,author?,ifBound?,deduplicationKey?,unlessRuleWorking?}), cairn.callTool(instanceId,tool,input), cairn.storeValue(name,value,key?), cairn.ruleConversationWorking(), cairn.valueEquals(name,expected), cairn.wait(seconds), cairn.steerConversation(key,message), cairn.answerQuestion(key,answer), cairn.cancelConversation(key). Check problems and pass the returned definition to create_hook_rule or replace_hook_rule. Top-level code alone is the legacy builder.";
    "preview_schedule", "read", SchedulePreviewInput => SchedulePreviewOutput,
        "Preview the next scheduled occurrences of a 5-field cron expression in an IANA timezone.";
    "create_hook_rule", "manage", CreateHookRuleInput => HookRule,
        "Create a hook rule for the account that authorized this connection. Use the clock trigger and a startAgent action to schedule an agent. Use ruleConversationWorking, or the unlessRuleWorking option of startAgent, to skip launches while the previous conversation works. creationId makes retries return the same rule. Installation agents write rules only for the person of a conversation that this person alone wrote, never in delegated or rule-started conversations.";
    "replace_hook_rule", "manage", ReplaceHookRuleInput => HookRule,
        "Save a new version of a rule at its current revision. Only its creator changes a rule; a triggering keeps the version it started with.";
    "set_hook_rule_enabled", "manage", SetHookRuleEnabledInput => HookRule,
        "Enable or disable a rule. Only its creator does; disabling stops its triggerings in progress.";
    "set_hook_rule_emergency_pause", "manage", SetHookRuleEmergencyPauseInput => HookRule,
        "Pause or resume any rule in an emergency. Only the installation owner does; pausing stops its triggerings in progress.";
    "lift_hook_rule_budget", "manage", HookRuleInput => HookRule,
        "Resume a rule suspended for exceeding an hourly cap. Its creator or the installation owner does.";
    "run_hook_rule", "run", HookRuleInput => HookRuleTriggering,
        "Trigger a clock hook rule immediately without waiting for its next scheduled occurrence. Only its creator does.";
    "duplicate_hook_rule", "manage", DuplicateHookRuleInput => HookRule,
        "Copy a rule for yourself, with access to every agent it uses. The copy starts disabled.";
    "list_hook_rule_templates", "read", ListHookRuleTemplatesInput => ListHookRuleTemplatesOutput,
        "List the rule templates plugins declare, for the instances on which an agent the caller may use holds a grant: each with its parameters and its rules, which use the instance they are installed from.";
    "install_hook_rule_template", "manage", InstallHookRuleTemplateInput => InstallHookRuleTemplateOutput,
        "Install a plugin's rule template from one of its instances: check the parameters, then create its rules, all or none, as ordinary rules owned by the installer, with no link to the template. creationId makes retries return the same rules. Each rule carries its warnings. Installation agents follow the limits of create_hook_rule.";
    "delete_hook_rule", "manage", HookRuleInput => DeleteHookRuleOutput,
        "Delete a rule and stop its triggerings in progress. Its creator or the installation owner does.";
}

fn decode<T: serde::de::DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|error| Error::bad(error.to_string()))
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
        Ok(match self.name {
            "list_hook_rules" => serde_json::to_value(list(s, decode(input)?, actor).await?)?,
            "get_hook_rule" => serde_json::to_value(get(s, decode(input)?, actor).await?)?,
            "list_hook_rule_versions" => {
                serde_json::to_value(versions(s, decode(input)?, actor).await?)?
            }
            "get_hook_rule_catalog" => {
                serde_json::to_value(catalog(s, decode(input)?, actor).await?)?
            }
            "list_hook_rule_triggerings" => {
                serde_json::to_value(triggerings(s, decode(input)?, actor).await?)?
            }
            "list_hook_rule_runs" => serde_json::to_value(runs(s, decode(input)?, actor).await?)?,
            "get_hook_rule_triggering" => {
                serde_json::to_value(triggering(s, decode(input)?, actor).await?)?
            }
            "validate_hook_rule" => {
                serde_json::to_value(validate(s, decode(input)?, actor).await?)?
            }
            "preview_schedule" => {
                serde_json::to_value(preview_schedule(s, decode(input)?, actor).await?)?
            }
            "create_hook_rule" => serde_json::to_value(create(s, decode(input)?, actor).await?)?,
            "replace_hook_rule" => serde_json::to_value(replace(s, decode(input)?, actor).await?)?,
            "set_hook_rule_enabled" => {
                serde_json::to_value(set_enabled(s, decode(input)?, actor).await?)?
            }
            "set_hook_rule_emergency_pause" => {
                serde_json::to_value(set_emergency_pause(s, decode(input)?, actor).await?)?
            }
            "lift_hook_rule_budget" => {
                serde_json::to_value(lift_budget(s, decode(input)?, actor).await?)?
            }
            "run_hook_rule" => serde_json::to_value(run_now(s, decode(input)?, actor).await?)?,
            "duplicate_hook_rule" => {
                serde_json::to_value(duplicate(s, decode(input)?, actor).await?)?
            }
            "list_hook_rule_templates" => {
                serde_json::to_value(list_templates(s, decode(input)?, actor).await?)?
            }
            "install_hook_rule_template" => {
                serde_json::to_value(install_template(s, decode(input)?, actor).await?)?
            }
            "delete_hook_rule" => {
                delete(s, decode(input)?, actor).await?;
                serde_json::to_value(DeleteHookRuleOutput { deleted: true })?
            }
            name => return Err(Error::not_found(format!("Unknown rule operation {name}"))),
        })
    }
}
