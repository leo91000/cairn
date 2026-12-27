use super::*;
use crate::store::columns;
use cairn_contracts::{
    HookRuleOverlap, HookRuleStepStatus, HookRuleTriggering, HookRuleTriggeringStatus,
};

/// This path is only for preparation failures, before invocation can have effects.
pub(super) fn pre_call_failure(error: Error) -> Result<Json> {
    if matches!(error.status, 408 | 429) || (error.status >= 500 && error.status != 502) {
        Ok(json!({ "retryAfter": 0, "error": error.message }))
    } else {
        Err(error)
    }
}

/// The instance of a tool and its package, when the tool exists there and takes this input.
pub(super) async fn callable(
    s: &Service,
    instance: &str,
    tool: &str,
    input: &Json,
) -> Result<(
    crate::plugins::connections::Connection,
    crate::plugins::registry::Package,
)> {
    let connection = required(
        s.store.plugin_instance(instance).await?,
        "This plugin instance no longer exists.",
    )?;
    if !connection.enabled {
        return Err(Error::conflict("This plugin instance is disabled."));
    }
    let package = crate::plugins::registry::active(s, &connection.plugin_id).await?;
    let declaration = package.manifest.tool(tool).ok_or_else(|| {
        Error::bad(format!(
            "{} has no tool named {tool}.",
            package.manifest.name
        ))
    })?;
    let valid = jsonschema::validator_for(&declaration.input_schema)
        .is_ok_and(|validator| validator.is_valid(input));
    if !valid {
        return Err(Error::bad(format!("The input does not fit {tool}.")));
    }
    Ok((connection, package))
}

pub(super) async fn call_tool(
    s: &Service,
    triggering: &str,
    agent: &str,
    instance: &str,
    tool: &str,
    input: &Json,
) -> Result<Json> {
    let prepared: Result<_> = async {
        let (connection, package) = callable(s, instance, tool, input).await?;
        let profile = required(
            s.store.agent_snapshot(agent).await?,
            "The execution agent no longer exists.",
        )?;
        let snapshot =
            crate::plugins::grant_authorization::Snapshot::capture(s, agent, None, &package)
                .await?;
        let scope = crate::plugins::grant_authorization::contribution_scope(
            s,
            snapshot,
            vec![connection],
            Kind::Tool,
            tool,
            input,
        )
        .await?;
        let payload = json!({
            "tool": tool,
            "input": input,
            "agent": { "id": agent, "name": crate::validation::text(&profile, "name") },
            "instances": scope.instances(),
        });
        let triggering = triggering.to_owned();
        let allowed = s
            .store
            .transaction(move |db| {
                let Some(current) = db.hook_triggering(&triggering)? else {
                    return Ok(false);
                };
                if !current.in_flight || guard(db, &current)? {
                    return Ok(false);
                }
                Ok(db
                    .0
                    .query_row(
                        "SELECT lease_until>?2 FROM hook_rule_triggerings WHERE id=?1",
                        params![triggering, now()],
                        |row| row.get::<_, Option<bool>>(0),
                    )?
                    .unwrap_or(false))
            })
            .await?;
        if !allowed {
            return Err(Error::conflict(
                "This triggering stopped before the tool could be called.",
            ));
        }
        Ok((package, scope, payload))
    }
    .await;
    let (package, scope, payload) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return pre_call_failure(error),
    };
    tokio::time::timeout(
        TOOL_TIMEOUT,
        crate::plugins::scope::invoke(s, &package, "tool", payload, &scope),
    )
    .await
    .map_err(|_| Error::unavailable("The tool did not answer in time; it may have taken effect."))?
}

#[derive(Debug, PartialEq)]
pub(super) enum ToolOutcome<'a> {
    Success,
    Retry(f64),
    Failed(&'a str),
}

pub(super) fn retry_delay(value: &Json) -> Option<f64> {
    let seconds = value.as_f64().or_else(|| {
        let text = value.as_str()?.trim();
        text.parse::<f64>().ok().or_else(|| {
            chrono::DateTime::parse_from_rfc2822(text)
                .ok()
                .map(|date| ((date.timestamp_millis() - now()) as f64 / 1000.0).max(0.0))
        })
    })?;
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

/// The legacy explicit no-effect reply and the bundled plugins' `ok` convention.
/// A status code alone never proves a mutation was not performed.
pub(super) fn tool_outcome(result: &Json) -> ToolOutcome<'_> {
    let Some(fields) = result.as_object() else {
        return ToolOutcome::Success;
    };
    let legacy = fields.contains_key("retryAfter")
        && fields.len() <= 2
        && fields
            .keys()
            .all(|key| key == "retryAfter" || key == "error");
    if legacy {
        return retry_delay(&result["retryAfter"]).map_or(
            ToolOutcome::Failed("The plugin returned an invalid retry delay."),
            ToolOutcome::Retry,
        );
    }
    if result["ok"] != false {
        return ToolOutcome::Success;
    }
    if result["retryable"] == true {
        return match fields.get("retryAfter").filter(|delay| !delay.is_null()) {
            Some(delay) => retry_delay(delay).map_or(
                ToolOutcome::Failed("The plugin returned an invalid retry delay."),
                ToolOutcome::Retry,
            ),
            None => ToolOutcome::Retry(0.0),
        };
    }
    ToolOutcome::Failed(
        result["message"]
            .as_str()
            .or_else(|| result["error"].as_str())
            .unwrap_or("The plugin reported a failure."),
    )
}

/// What a tool's answer means for its action, with the part of it the step's history
/// keeps. Deciding what follows, a retry included, belongs to the caller.
fn classify(answer: &Result<Json>) -> (Option<&Json>, ToolOutcome<'_>) {
    let result = match answer {
        Ok(result) => result,
        Err(error) => return (None, ToolOutcome::Failed(&error.message)),
    };
    if serde_json::to_vec(result).map_or(true, |bytes| bytes.len() > evaluate::MAX_BYTES) {
        let error = "The tool's result is larger than 256 KiB.";
        return (None, ToolOutcome::Failed(error));
    }
    (Some(result), tool_outcome(result))
}

pub(super) fn node<'a>(steps: &'a [RuleNode], id: &str) -> Option<&'a RuleNode> {
    for node in steps {
        if node.id() == id {
            return Some(node);
        }
        let found = match node {
            RuleNode::If {
                then, otherwise, ..
            } => self::node(then, id).or_else(|| self::node(otherwise, id)),
            RuleNode::ForEach { body, .. } => self::node(body, id),
            RuleNode::Action { .. } => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

pub(super) enum Step {
    Continue,
    Done,
}

/// Runs one action, then returns the slot so another rule can progress. Only a
/// successful nonterminal action releases its lease; ambiguous effects never replay.
pub(super) async fn run(s: &Arc<Service>, id: &str) -> Result<()> {
    if let Step::Continue = step(s, id).await? {
        let id = id.to_owned();
        s.store.transaction(move |db| {
            db.0.execute(
                "UPDATE hook_rule_triggerings SET lease_until=NULL WHERE id=? AND status='running' AND in_flight=0",
                [id],
            )?;
            Ok(())
        }).await?;
    }
    Ok(())
}

/// What the interpreter decided before an effect, computed off the async runtime.
pub(super) enum Plan {
    Done,
    Overlap(String),
    Fail(String),
    Act(Box<Acting>),
}

/// An action and its evaluated input, with the cursor standing after it.
pub(super) struct Acting {
    pub(super) node: RuleNode,
    pub(super) input: Json,
    pub(super) cursor: Cursor,
}

/// How long the pure part of one step may take: walking blocks and evaluating values.
pub(super) const EVALUATION: std::time::Duration = std::time::Duration::from_secs(10);

pub(super) fn actions(nodes: &[RuleNode], ids: &mut Vec<String>) {
    for node in nodes {
        match node {
            RuleNode::If {
                then, otherwise, ..
            } => {
                actions(then, ids);
                actions(otherwise, ids);
            }
            RuleNode::ForEach { body, .. } => actions(body, ids),
            RuleNode::Action { id, .. } => ids.push(id.clone()),
        }
    }
}

/// Walks to the next action and evaluates its input. A pending action keeps the input
/// it was evaluated with. `unknown` names the actions a trial did not run.
pub(super) fn plan(
    definition: &cairn_contracts::HookRuleDefinition,
    mut cursor: Cursor,
    pending: Option<Pending>,
    mut base: Variables,
    facts: &dyn Facts,
    unknown: BTreeSet<String>,
) -> Plan {
    if let Err(error) = evaluate::check_deadline() {
        return Plan::Fail(error);
    }
    let steps = &definition.steps;
    if let Some(pending) = pending {
        return match node(steps, &pending.node_id) {
            Some(node) => Plan::Act(Box::new(Acting {
                node: node.clone(),
                input: pending.input,
                cursor,
            })),
            None => Plan::Fail("A pending step is missing from its rule version.".into()),
        };
    }
    let mut ids = Vec::new();
    actions(steps, &mut ids);
    base.insert("steps", cursor.steps(&ids));
    let evaluator = match evaluate::Evaluator::new(&base) {
        Ok(evaluator) => evaluator.without_results(unknown),
        Err(error) => return Plan::Fail(error),
    };
    let node = match cursor.advance(steps, &evaluator, facts) {
        Ok(Some(node)) => node,
        Ok(None) => return Plan::Done,
        Err(error) => return Plan::Fail(error),
    };
    evaluate_action(node, &evaluator, cursor, None)
}

pub(super) fn evaluate_action(
    node: &RuleNode,
    evaluator: &evaluate::Evaluator,
    cursor: Cursor,
    pending: Option<&Pending>,
) -> Plan {
    if let Some(pending) = pending {
        return Plan::Act(Box::new(Acting {
            node: node.clone(),
            input: pending.input.clone(),
            cursor,
        }));
    }
    let RuleNode::Action { action, .. } = node else {
        return Plan::Fail("The interpreter stopped on a block.".into());
    };
    let items = cursor.items();
    let input = match action {
        RuleAction::CallTool { input, .. } => input
            .iter()
            .map(|(key, value)| Ok((key.clone(), evaluator.value(value, &items)?)))
            .collect::<std::result::Result<Map<_, _>, String>>()
            .map(Json::Object),
        RuleAction::StoreValue {
            scope: RuleValueScope::Rule,
            value,
            ..
        } => evaluator.value(value, &items),
        RuleAction::Wait { seconds } => evaluator.value(seconds, &items),
        _ => conversation_input(action, evaluator, &items),
    };
    let starts_agent = matches!(action, RuleAction::StartAgent { .. });
    let input_limit = if starts_agent {
        validation::MAX_START_AGENT_INPUT
    } else {
        evaluate::MAX_BYTES
    };
    match input {
        Ok(input) if serde_json::to_vec(&input).map_or(true, |bytes| bytes.len() > input_limit) => {
            let limit = if starts_agent {
                "the encoded brief limit"
            } else {
                "256 KiB"
            };
            Plan::Fail(format!("{}: the action input exceeds {limit}.", node.id()))
        }
        Ok(input) => Plan::Act(Box::new(Acting {
            node: node.clone(),
            input,
            cursor,
        })),
        Err(error) => Plan::Fail(format!("{}: {error}", node.id())),
    }
}

/// The evaluated input of a conversation action: its key, texts and author.
pub(super) fn conversation_input(
    action: &RuleAction,
    evaluator: &evaluate::Evaluator,
    items: &Map<String, Json>,
) -> std::result::Result<Json, String> {
    let key = |value: &RuleValue| conversations::key(&evaluator.value(value, items)?);
    let text = |value: &RuleValue, what: &str| match evaluator.value(value, items)? {
        Json::String(text) => Ok(Json::String(text)),
        _ => Err(format!("the {what} is not text.")),
    };
    Ok(match action {
        RuleAction::StartAgent {
            prompt,
            key: bound,
            author,
            if_bound,
            deduplication_key,
            ..
        } => {
            let mut input = json!({ "prompt": text(prompt, "prompt")? });
            if let Some(bound) = bound {
                input["key"] = key(bound)?.into();
                if *if_bound == Some(StartAgentIfBound::Steer) {
                    input["ifBound"] = "steer".into();
                }
                if let Some(deduplication) = deduplication_key {
                    let value = evaluator.value(deduplication, items)?;
                    input["deduplicationKey"] = conversations::deduplication_key(&value)?.into();
                }
            }
            if let Some(author) = author {
                let value = super::super::interpreter::lenient(author, evaluator, items)?;
                input["author"] = conversations::author(&value)?.into();
            }
            input
        }
        RuleAction::SteerConversation {
            key: bound,
            message,
        } => {
            json!({ "key": key(bound)?, "message": text(message, "message")? })
        }
        RuleAction::CancelConversation { key: bound } => json!({ "key": key(bound)? }),
        RuleAction::AnswerQuestion { key: bound, answer } => {
            json!({ "key": key(bound)?, "answer": evaluator.value(answer, items)? })
        }
        RuleAction::StoreValue {
            key: Some(bound),
            value,
            ..
        } => json!({ "key": key(bound)?, "value": evaluator.value(value, items)? }),
        _ => return Err("this action has no conversation key.".into()),
    })
}

/// What Cairn predicates read, from the planner's blocking thread.
pub(super) struct EngineFacts {
    working: std::cell::Cell<Option<String>>,
    pub(super) store: crate::store::Store,
    pub(super) runtime: tokio::runtime::Handle,
    pub(super) rule: String,
    pub(super) creator: String,
    pub(super) triggering: String,
    pub(super) unsure: bool,
}

impl EngineFacts {
    fn known(&self) -> std::result::Result<(), String> {
        if self.unsure {
            return Err(UNKNOWN_RESULT.into());
        }
        Ok(())
    }
}

impl Facts for EngineFacts {
    fn conversation(&self, key: &str) -> std::result::Result<Option<Option<String>>, String> {
        self.known()?;
        // A trial by an agent has no creator yet, whose conversations would count.
        if self.creator.is_empty() {
            return Err(UNKNOWN_RESULT.into());
        }

        let (creator, key) = (self.creator.clone(), key.to_owned());
        self.runtime
            .block_on(
                self.store
                    .read(move |db| conversations::bound_author(db, &creator, &key)),
            )
            .map_err(|error| error.message)
    }

    fn author_triggerings(
        &self,
        author: &str,
        window_minutes: u32,
    ) -> std::result::Result<u32, String> {
        let (rule, author, triggering) = (
            self.rule.clone(),
            author.to_owned(),
            self.triggering.clone(),
        );
        let since = now() - i64::from(window_minutes) * 60_000;
        self.runtime
            .block_on(self.store.read(move |db| {
                conversations::author_triggerings(db, &rule, &author, since, &triggering)
            }))
            .map_err(|error| error.message)
    }

    fn rule_conversation_working(&self) -> std::result::Result<bool, String> {
        self.known()?;
        let rule = self.rule.clone();
        let working = self
            .runtime
            .block_on(
                self.store
                    .read(move |db| conversations::working_conversation(db, &rule)),
            )
            .map_err(|error| error.message)?;
        let answer = working.is_some();
        self.working.set(working);
        Ok(answer)
    }
}

/// Stops a triggering whose rule must not act anymore, in the transaction that would
/// record its next effect. Returns whether it stopped.
pub(super) fn guard(db: &Db<'_>, t: &Triggering) -> Result<bool> {
    let Some(current) = db.hook_triggering(&t.id)? else {
        return Ok(true);
    };
    if current.status != HookRuleTriggeringStatus::Running {
        return Ok(true);
    }
    let Some(row) = db.hook_rule(&t.rule_id)? else {
        return Ok(true);
    };
    for number in [row.version, t.version] {
        let version = required(
            db.hook_rule_version(&t.rule_id, number)?,
            "Rule version not found",
        )?;
        if let Some(reason) = blocked(db, &row, &version)? {
            db.save_hook_triggering(
                &current,
                HookRuleTriggeringStatus::Stopped,
                None,
                Some(&reason),
            )?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// A late answer can complete the step's history, but never revive a triggering
/// stopped by its creator, the owner, lost rights or an expired executor lease.
pub(super) fn record_late_tool_result(
    db: &Db<'_>,
    t: &Triggering,
    node: &RuleNode,
    position: u32,
    attempts: u32,
    answer: &Result<Json>,
) -> Result<()> {
    let (result, outcome) = classify(answer);
    let (status, error) = match outcome {
        ToolOutcome::Success => (HookRuleStepStatus::Completed, None),
        ToolOutcome::Retry(_) => (
            HookRuleStepStatus::Failed,
            Some("The triggering stopped before this action could be retried."),
        ),
        ToolOutcome::Failed(error) => (HookRuleStepStatus::Failed, Some(error)),
    };
    let record = StepRecord {
        status,
        input: None,
        result,
        error,
    };
    db.record_step(&t.id, position, node, attempts, record)?;
    db.0.execute(
        "UPDATE hook_rule_triggerings SET in_flight=0,pending=NULL,updated_at=?2 WHERE id=?1",
        params![t.id, now()],
    )?;
    Ok(())
}

/// Fails a triggering before an effect, without recording one.
pub(super) fn refuse(db: &Db<'_>, t: &Triggering, error: &str) -> Result<Step> {
    db.save_hook_triggering(t, HookRuleTriggeringStatus::Failed, None, Some(error))?;
    Ok(Step::Done)
}

/// Whether planning serves a triggering, or a trial whose actions never ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Live,
    Trial {
        /// An earlier action would have changed the conversations.
        unsure: bool,
    },
}

/// Also thrown by `handler.js`: a trial cannot tell what follows.
pub(super) use super::super::formula::UNKNOWN_RESULT;

/// What a trial records for an action whose result nobody has.
pub(super) fn unknown_result() -> Json {
    json!({ "cairnUnknownResult": true })
}

/// The next action of a triggering, or how it ends. Reads, and never acts.
pub(super) async fn plan_next(
    s: &Service,
    definition: &cairn_contracts::HookRuleDefinition,
    triggering: &Triggering,
    creator: &str,
    values: Map<String, Json>,
    mode: Mode,
) -> Result<Plan> {
    if let Some(handler) = &definition.handler {
        return match handler::plan(s, definition, handler, triggering, values, mode).await {
            Err(error) if mode != Mode::Live && error.status == 429 => Err(error),
            plan => Ok(plan.unwrap_or_else(|error| Plan::Fail(error.message))),
        };
    }

    let base = base(&triggering.event, values, triggering.created_at);
    let (definition, cursor, pending) = (
        definition.clone(),
        triggering.cursor.clone(),
        triggering.pending.clone(),
    );
    // A real result is never taken for the mark of a trial.
    let unknown = match mode {
        Mode::Live => BTreeSet::new(),
        Mode::Trial { .. } => cursor
            .steps
            .iter()
            .filter(|(_, result)| **result == unknown_result())
            .map(|(id, _)| id.clone())
            .collect(),
    };
    let deadline = std::time::Instant::now() + EVALUATION;
    let facts = EngineFacts {
        working: std::cell::Cell::default(),
        store: s.store.clone(),
        runtime: tokio::runtime::Handle::current(),
        rule: triggering.rule_id.clone(),
        creator: creator.to_owned(),
        triggering: triggering.id.clone(),
        unsure: mode == Mode::Trial { unsure: true },
    };
    let planned = tokio::time::timeout(
        EVALUATION,
        tokio::task::spawn_blocking(move || {
            evaluate::with_deadline(deadline, || {
                let planned = plan(&definition, cursor, pending, base, &facts, unknown);
                if matches!(planned, Plan::Done)
                    && let Some(chat) = facts.working.take()
                {
                    return Plan::Overlap(chat);
                }
                planned
            })
        }),
    )
    .await;
    match planned {
        Err(_) => Ok(Plan::Fail(
            "Evaluating this step took more than 10 seconds.".into(),
        )),
        Ok(planned) => planned.map_err(Error::internal),
    }
}

pub(super) async fn step(s: &Arc<Service>, id: &str) -> Result<Step> {
    let resumed = Instant::now();
    let Some(Loaded {
        mut triggering,
        row,
        version,
        values,
    }) = load(s, id).await?
    else {
        return Ok(Step::Done);
    };
    if triggering.status != HookRuleTriggeringStatus::Running {
        return Ok(Step::Done);
    }
    let reason = {
        let (row, version) = (row.clone(), version.clone());
        s.store.read(move |db| blocked(db, &row, &version)).await?
    };
    if let Some(reason) = reason {
        finish(
            s,
            triggering,
            HookRuleTriggeringStatus::Stopped,
            Some(reason),
        )
        .await?;
        return Ok(Step::Done);
    }

    let planned = plan_next(
        s,
        &version.definition,
        &triggering,
        &row.creator_account_id,
        values,
        Mode::Live,
    )
    .await?;
    let (node, input, cursor) = match planned {
        Plan::Overlap(chat) => {
            if triggering.actions == 0 {
                triggering.cursor.overlap = Some(chat);
            }
            finish(s, triggering, HookRuleTriggeringStatus::Completed, None).await?;
            return Ok(Step::Done);
        }
        Plan::Done => {
            finish(s, triggering, HookRuleTriggeringStatus::Completed, None).await?;
            return Ok(Step::Done);
        }
        Plan::Fail(error) => {
            finish(s, triggering, HookRuleTriggeringStatus::Failed, Some(error)).await?;
            return Ok(Step::Done);
        }
        Plan::Act(acting) => {
            let Acting {
                node,
                input,
                cursor,
            } = *acting;
            (node, input, cursor)
        }
    };
    // A member's triggering acts only on a recently verified membership, and checks it
    // again after each wait. The cursor stays where it is until it does.
    if !row.creator_owner {
        let verified = if triggering.verify {
            s.memberships.verify_membership_since(s, resumed).await
        } else {
            s.memberships
                .verify_membership(s, std::time::Duration::from_secs(60))
                .await
        };
        if verified.is_err() {
            triggering.verify = true;
            let since = *triggering.verify_since.get_or_insert_with(now);
            if now() - since > MEMBERSHIP_PATIENCE {
                let error = "Its creator's membership could not be verified for seven days.";
                finish(
                    s,
                    triggering,
                    HookRuleTriggeringStatus::Failed,
                    Some(error.into()),
                )
                .await?;
            } else {
                let at = now() + 60_000;
                let note = "Waiting to verify its creator's membership.";
                s.store
                    .transaction(move |db| {
                        if guard(db, &triggering)? {
                            return Ok(());
                        }
                        db.save_hook_triggering(
                            &triggering,
                            HookRuleTriggeringStatus::Waiting,
                            Some(at),
                            Some(note),
                        )
                    })
                    .await?;
            }
            return Ok(Step::Done);
        }
        triggering.verify = false;
        triggering.verify_since = None;
    }

    let RuleNode::Action { action, .. } = &node else {
        return Err(Error::internal("The interpreter stopped on a block."));
    };
    let position = triggering
        .pending
        .as_ref()
        .map_or(triggering.actions, |pending| pending.position);
    let attempts = triggering
        .pending
        .as_ref()
        .map_or(1, |pending| pending.attempts + 1);
    let agent = version.definition.execution_agent_id.to_string();

    match action {
        RuleAction::StartAgent { .. }
        | RuleAction::SteerConversation { .. }
        | RuleAction::CancelConversation { .. }
        | RuleAction::AnswerQuestion { .. }
        | RuleAction::StoreValue {
            scope: RuleValueScope::Conversation,
            ..
        } => {
            let acting = Act {
                triggering,
                row,
                version,
                node: node.clone(),
                position,
                cursor,
                input,
            };
            act(s, acting).await
        }
        RuleAction::CallTool {
            instance_id, tool, ..
        } => {
            // Persist the action as in flight before it can take effect.
            let mut prepared = triggering.clone();
            prepared.cursor = cursor;
            prepared.pending = Some(Pending {
                node_id: node.id().to_owned(),
                position,
                attempts,
                input: input.clone(),
            });
            prepared.in_flight = true;
            if attempts == 1 {
                prepared.actions += 1;
            }
            prepared.tool_calls += 1;
            let (record, recorded_input) = (node.clone(), input.clone());
            let go = s
                .store
                .transaction(move |db| {
                    if db.hook_triggering(&triggering.id)?.is_none() || guard(db, &triggering)? {
                        return Ok(None);
                    }
                    if prepared.tool_calls > validation::MAX_TOOL_CALLS {
                        let error = format!(
                            "This triggering called more than {} tools.",
                            validation::MAX_TOOL_CALLS
                        );
                        refuse(db, &triggering, &error)?;
                        return Ok(None);
                    }
                    if !count(db, &mut prepared, &row, &version)? {
                        refuse(
                            db,
                            &triggering,
                            "The rule reached its hourly limit of triggerings.",
                        )?;
                        return Ok(None);
                    }
                    conversations::record_authors(db, &prepared)?;
                    let running = StepRecord {
                        status: HookRuleStepStatus::Running,
                        input: Some(&recorded_input),
                        result: None,
                        error: None,
                    };
                    db.record_step(&prepared.id, position, &record, attempts, running)?;
                    db.save_hook_triggering(
                        &prepared,
                        HookRuleTriggeringStatus::Running,
                        None,
                        None,
                    )?;
                    Ok(Some(prepared))
                })
                .await?;
            let Some(mut prepared) = go else {
                return Ok(Step::Done);
            };
            let result = call_tool(
                s,
                &prepared.id,
                &agent,
                &instance_id.to_string(),
                tool,
                &input,
            )
            .await;
            s.store
                .transaction(move |db| {
                    let Some(current) = db.hook_triggering(&prepared.id)? else {
                        return Ok(Step::Done);
                    };
                    if current.status != HookRuleTriggeringStatus::Running || !current.in_flight {
                        record_late_tool_result(db, &current, &node, position, attempts, &result)?;
                        return Ok(Step::Done);
                    }
                    prepared.in_flight = false;
                    let (kept, outcome) = classify(&result);
                    let fail = |error: &str| {
                        let failed = StepRecord {
                            status: HookRuleStepStatus::Failed,
                            input: None,
                            result: kept,
                            error: Some(error),
                        };
                        db.record_step(&prepared.id, position, &node, attempts, failed)?;
                        refuse(db, &prepared, error)
                    };
                    match outcome {
                        ToolOutcome::Success => {}
                        ToolOutcome::Failed(error) => return fail(error),
                        ToolOutcome::Retry(seconds) => {
                            if attempts >= MAX_ATTEMPTS {
                                return fail(&format!(
                                    "The service refused this action {attempts} times."
                                ));
                            }
                            let backoff = 2f64.powi(attempts as i32).min(3600.0);
                            let at = now();
                            let delay = (seconds.max(backoff) * 1000.0).ceil();
                            if !delay.is_finite()
                                || delay > f64::from(validation::MAX_WAIT_SECONDS) * 1000.0
                            {
                                return fail(
                                    "The service requested a retry more than seven days away.",
                                );
                            }
                            if waiting_count(db, &prepared.rule_id, &prepared.id)? >= MAX_WAITING {
                                return fail("This rule already has 20 triggerings waiting.");
                            }
                            prepared.verify = true;
                            let resumes_at = at + delay as i64;
                            let retrying = StepRecord {
                                status: HookRuleStepStatus::Retrying,
                                input: None,
                                result: kept,
                                error: None,
                            };
                            db.record_step(&prepared.id, position, &node, attempts, retrying)?;
                            db.save_hook_triggering(
                                &prepared,
                                HookRuleTriggeringStatus::Retrying,
                                Some(resumes_at),
                                None,
                            )?;
                            return Ok(Step::Done);
                        }
                    }
                    let completed = StepRecord {
                        status: HookRuleStepStatus::Completed,
                        input: None,
                        result: kept,
                        error: None,
                    };
                    db.record_step(&prepared.id, position, &node, attempts, completed)?;
                    prepared.cursor.steps.insert(node.id().to_owned(), result?);
                    prepared.pending = None;
                    db.save_hook_triggering(
                        &prepared,
                        HookRuleTriggeringStatus::Running,
                        None,
                        None,
                    )?;
                    Ok(Step::Continue)
                })
                .await
        }
        RuleAction::StoreValue { name, .. } => {
            if let Err(error) = rememberable(&node, &input) {
                finish(s, triggering, HookRuleTriggeringStatus::Failed, Some(error)).await?;
                return Ok(Step::Done);
            }
            let name = name.clone();
            s.store
                .transaction(move |db| {
                    if db.hook_triggering(&triggering.id)?.is_none() || guard(db, &triggering)? {
                        return Ok(Step::Done);
                    }
                    // An older builder version may still be running after conversion.
                    let current = required(db.hook_rule(&row.id)?, "Rule not found")?;
                    let needs_snapshot = version.definition.handler.is_some()
                        || (current.version != triggering.version
                            && required(db.hook_rule_version(&row.id, current.version)?, "Rule version not found")?
                                .definition.handler.is_some());
                    if needs_snapshot
                        && let Some(problem) = handler_snapshot_problem(db, &row.id, Some((&name, &input)))?
                    {
                        return refuse(db, &triggering, &problem.message);
                    }

                    let state_bytes: i64 = db.0.query_row(
                        "SELECT coalesce(sum(length(CAST(value AS BLOB))),0) FROM hook_rule_values WHERE rule_id=?1 AND name<>?2",
                        params![row.id, name], |row| row.get(0),
                    )?;
                    if state_bytes as usize + input.to_string().len() > MAX_RULE_VALUES_BYTES {
                        return refuse(db, &triggering, TOO_MANY_VALUES);
                    }
                    let mut stored = triggering.clone();
                    stored.cursor = cursor;
                    stored.actions += 1;
                    if !count(db, &mut stored, &row, &version)? {
                        return refuse(db, &triggering, "The rule reached its hourly limit of triggerings.");
                    }
                    conversations::record_authors(db, &stored)?;
                    db.0.prepare_cached(
                        "INSERT INTO hook_rule_values VALUES(?1,?2,?3,?4) \
                         ON CONFLICT(rule_id,name) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
                    )?
                    .execute(params![row.id, name, input.to_string(), now()])?;
                    let completed = StepRecord {
                        status: HookRuleStepStatus::Completed,
                        input: Some(&input),
                        result: Some(&input),
                        error: None,
                    };
                    db.record_step(&stored.id, position, &node, 1, completed)?;
                    stored.cursor.steps.insert(node.id().to_owned(), input.clone());
                    db.save_hook_triggering(&stored, HookRuleTriggeringStatus::Running, None, None)?;
                    Ok(Step::Continue)
                })
                .await
        }
        RuleAction::Wait { .. } => {
            let seconds = match wait_seconds(&node, &input) {
                Ok(seconds) => seconds,
                Err(error) => {
                    finish(s, triggering, HookRuleTriggeringStatus::Failed, Some(error)).await?;
                    return Ok(Step::Done);
                }
            };
            s.store
                .transaction(move |db| {
                    if db.hook_triggering(&triggering.id)?.is_none() || guard(db, &triggering)? {
                        return Ok(Step::Done);
                    }
                    let waiting = waiting_count(db, &row.id, &triggering.id)?;
                    if waiting >= MAX_WAITING {
                        let error =
                            format!("This rule already has {MAX_WAITING} triggerings waiting.");
                        return refuse(db, &triggering, &error);
                    }
                    let mut waiting = triggering.clone();
                    waiting.cursor = cursor;
                    waiting.actions += 1;
                    if !count(db, &mut waiting, &row, &version)? {
                        return refuse(
                            db,
                            &triggering,
                            "The rule reached its hourly limit of triggerings.",
                        );
                    }
                    conversations::record_authors(db, &waiting)?;
                    let resumes = now() + (seconds * 1000.0) as i64;
                    let result = json!({ "resumesAt": resumes });
                    let completed = StepRecord {
                        status: HookRuleStepStatus::Completed,
                        input: None,
                        result: Some(&result),
                        error: None,
                    };
                    db.record_step(&waiting.id, position, &node, 1, completed)?;
                    waiting.cursor.steps.insert(node.id().to_owned(), result);
                    waiting.verify = true;
                    db.save_hook_triggering(
                        &waiting,
                        HookRuleTriggeringStatus::Waiting,
                        Some(resumes),
                        None,
                    )?;
                    Ok(Step::Done)
                })
                .await
        }
    }
}

pub(super) fn wait_seconds(node: &RuleNode, input: &Json) -> std::result::Result<f64, String> {
    input
        .as_f64()
        .filter(|seconds| (1.0..=f64::from(validation::MAX_WAIT_SECONDS)).contains(seconds))
        .ok_or_else(|| format!("{}: wait from 1 second to 7 days.", node.id()))
}

const TOO_MANY_VALUES: &str = "This rule's remembered values exceed 1 MiB.";

/// Why a rule could not remember these values together.
pub(super) fn values_problem(
    values: &Map<String, Json>,
    handler: bool,
) -> Result<std::result::Result<(), String>> {
    if handler && let Some(problem) = snapshot_problem(values)? {
        return Ok(Err(problem.message));
    }
    let bytes: usize = values.values().map(|value| value.to_string().len()).sum();
    Ok(if bytes > MAX_RULE_VALUES_BYTES {
        Err(TOO_MANY_VALUES.into())
    } else {
        Ok(())
    })
}

pub(super) fn rememberable(node: &RuleNode, input: &Json) -> std::result::Result<(), String> {
    if serde_json::to_vec(input).map_or(true, |bytes| bytes.len() > 65_536) {
        return Err(format!(
            "{}: a remembered value has at most 64 KiB.",
            node.id()
        ));
    }
    Ok(())
}

/// A conversation action and the triggering it belongs to.
pub(super) struct Act {
    pub(super) triggering: Triggering,
    pub(super) row: RuleRow,
    pub(super) version: VersionRow,
    pub(super) node: RuleNode,
    pub(super) position: u32,
    pub(super) cursor: Cursor,
    pub(super) input: Json,
}

/// Quick schedules have one guarded launch.
fn guarded_clock_launch(definition: &cairn_contracts::HookRuleDefinition) -> bool {
    let [
        RuleNode::If {
            condition,
            then,
            otherwise,
            ..
        },
    ] = definition.steps.as_slice()
    else {
        return false;
    };
    let cairn_contracts::RuleCondition::Not { condition } = condition else {
        return false;
    };
    matches!(
        definition.trigger,
        cairn_contracts::HookRuleTrigger::Clock { .. }
    ) && matches!(
        condition.as_ref(),
        cairn_contracts::RuleCondition::RuleConversationWorking {}
    ) && matches!(
        then.as_slice(),
        [RuleNode::Action {
            action: RuleAction::StartAgent { .. },
            ..
        }]
    ) && otherwise.is_empty()
}

/// Runs a conversation action. Its effect and its record share one transaction, so it
/// is never ambiguous: a failure leaves nothing done and is recorded as such.
pub(super) async fn act(s: &Arc<Service>, acting: Act) -> Result<Step> {
    let Act {
        triggering,
        row,
        version,
        node,
        position,
        cursor,
        input,
    } = acting;
    let RuleNode::Action { action, .. } = &node else {
        return Err(Error::internal("The interpreter stopped on a block."));
    };
    let action = action.clone();
    if let Err(error) = conversations::prepare(s, &row, &action, &input).await {
        let error = format!("{}: {}", node.id(), error.message);
        finish(s, triggering, HookRuleTriggeringStatus::Failed, Some(error)).await?;
        return Ok(Step::Done);
    }
    // Cancelling stops a turn: it follows the worker's lock, like Stop from a person.
    let active = if matches!(action, RuleAction::CancelConversation { .. }) {
        Some(s.worker.active.lock().await)
    } else {
        None
    };
    let executing: HashSet<String> = active
        .as_ref()
        .map(|active| active.keys().cloned().collect())
        .unwrap_or_default();
    let depth = conversations::chain_depth(&triggering.event).saturating_add(1);
    let meters = conversations::meters(&action);
    let guard_working = matches!(action, RuleAction::StartAgent { .. })
        && guarded_clock_launch(&version.definition);
    let skip_working = matches!(
        action,
        RuleAction::StartAgent {
            unless_rule_working: true,
            ..
        }
    );
    let effect = action.clone();
    let (step, result) = s
        .store
        .transaction(move |db| {
            if db.hook_triggering(&triggering.id)?.is_none() || guard(db, &triggering)? {
                return Ok((Step::Done, None));
            }
            // Input can arrive for the earlier conversation during preparation.
            // Recheck before admitting this slot or consuming its budget.
            if (guard_working || skip_working)
                && let Some(chat) = conversations::working_conversation(db, &row.id)?
            {
                let mut acting = triggering.clone();
                acting.cursor = cursor;
                acting.cursor.overlap = Some(chat);
                if guard_working {
                    db.save_hook_triggering(
                        &acting,
                        HookRuleTriggeringStatus::Completed,
                        None,
                        None,
                    )?;
                    return Ok((Step::Done, None));
                }

                // An explicit launch continues the handler without using either
                // hourly cap. The replay result never contains the conversation.
                acting.actions += 1;
                acting.cursor.skipped += 1;
                let result = json!({ "started": false, "skipped": true });
                let skipped = StepRecord {
                    status: HookRuleStepStatus::Completed,
                    input: Some(&input),
                    result: Some(&result),
                    error: None,
                };
                db.record_step(&acting.id, position, &node, 1, skipped)?;
                acting.cursor.steps.insert(node.id().to_owned(), result);
                db.save_hook_triggering(&acting, HookRuleTriggeringStatus::Running, None, None)?;
                return Ok((Step::Continue, None));
            }
            let mut acting = triggering.clone();
            acting.cursor = cursor;
            acting.actions += 1;
            if !count(db, &mut acting, &row, &version)? {
                let error = "The rule reached its hourly limit of triggerings.";
                return Ok((refuse(db, &triggering, error)?, None));
            }
            // A start its conversation already received, or one holding a conversation
            // that waits for a person, sends nothing: it does not use the conversation cap.
            let duplicate = conversations::duplicate(db, &row, &version, depth, &effect, &input)?;
            let meters = meters
                && duplicate.is_none()
                && !conversations::holds(db, &row, &version, depth, &effect, &input)?;
            if meters && !conversations::count_conversation(db, &row, &version)? {
                let error = "The rule reached its hourly limit of conversations.";
                return Ok((refuse(db, &triggering, error)?, None));
            }
            conversations::record_authors(db, &acting)?;
            let context = conversations::Acting {
                row: &row,
                version: &version,
                event: &triggering.event,
                depth,
                executing: &executing,
            };
            db.0.execute_batch("SAVEPOINT rule_action")?;
            let mut stopped = Vec::new();
            let outcome = match duplicate {
                Some(result) => Ok(result),
                None => conversations::effect(&mut stopped, db, &context, &effect, &input),
            };
            match outcome {
                Ok(result) => {
                    db.0.execute_batch("RELEASE rule_action")?;
                    if meters {
                        conversations::record_conversation(db, &acting, position)?;
                    }
                    let completed = StepRecord {
                        status: HookRuleStepStatus::Completed,
                        input: Some(&input),
                        result: Some(&result),
                        error: None,
                    };
                    db.record_step(&acting.id, position, &node, 1, completed)?;
                    acting
                        .cursor
                        .steps
                        .insert(node.id().to_owned(), result.clone());
                    db.save_hook_triggering(
                        &acting,
                        HookRuleTriggeringStatus::Running,
                        None,
                        None,
                    )?;
                    Ok((Step::Continue, Some((result, stopped))))
                }
                Err(error) => {
                    db.0.execute_batch("ROLLBACK TO rule_action; RELEASE rule_action")?;
                    let error = format!("{}: {}", node.id(), error.message);
                    let failed = StepRecord {
                        status: HookRuleStepStatus::Failed,
                        input: Some(&input),
                        result: None,
                        error: Some(&error),
                    };
                    db.record_step(&acting.id, position, &node, 1, failed)?;
                    db.save_hook_triggering(
                        &acting,
                        HookRuleTriggeringStatus::Failed,
                        None,
                        Some(&error),
                    )?;
                    Ok((Step::Done, None))
                }
            }
        })
        .await?;
    if let (RuleAction::CancelConversation { .. }, Some((result, stopped))) = (&action, &result) {
        if result["cancelled"] == false
            && let Some(chat) = result["conversationId"].as_str()
        {
            s.accepted_jobs.revoke_chat(chat);
        }
        for chat in stopped {
            s.accepted_jobs.revoke_chat(chat);
            if let Some(cancel) = active.as_ref().and_then(|workers| workers.get(chat)) {
                cancel.cancel();
            }
        }
    }
    drop(active);
    if result.is_some() {
        s.worker.notify();
    }
    Ok(step)
}

/// Whether a viewer sees a triggering's event, actions and errors.
pub(super) fn details_visible(
    db: &Db<'_>,
    row: &RuleRow,
    definition: &cairn_contracts::HookRuleDefinition,
    viewer: &super::super::Viewer,
) -> Result<bool> {
    details_visible_for_agent(db, row, &definition.execution_agent_id.to_string(), viewer)
}

fn details_visible_for_agent(
    db: &Db<'_>,
    row: &RuleRow,
    agent: &str,
    viewer: &super::super::Viewer,
) -> Result<bool> {
    let Some(account) = &viewer.account else {
        return Ok(true);
    };
    if viewer.owner || *account == row.creator_account_id {
        return Ok(true);
    }
    super::super::validation::Creator {
        account: account.clone(),
        owner: false,
    }
    .uses_agent(db, agent)
}

/// Every member can read an active conversation (ADR-0075). The link is a
/// triggering detail, so also require access to this version's history.
fn overlap(db: &Db<'_>, rule: &str, chat: &str, details_visible: bool) -> Result<HookRuleOverlap> {
    let visible = details_visible
        && db
            .0
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM hook_rule_conversations h
         JOIN conversations c ON c.id=h.chat_id
         WHERE h.rule_id=?1 AND h.chat_id=?2 AND c.lifecycle='active')",
            )?
            .query_row(params![rule, chat], |row| row.get::<_, bool>(0))?;
    Ok(HookRuleOverlap {
        conversation_id: if visible {
            uuid::Uuid::parse_str(chat).ok()
        } else {
            None
        },
    })
}

/// A warning, never a block: keep scheduling and clear it as soon as the
/// conversation stops working or a different outcome finishes.
pub(crate) fn repeated_overlap(
    db: &Db<'_>,
    row: &RuleRow,
    details_visible: bool,
) -> Result<Option<HookRuleOverlap>> {
    let chat: Option<String> =
        db.0.prepare_cached(
            "SELECT chat FROM (
                SELECT json_extract(cursor,'$.overlap') AS chat FROM hook_rule_triggerings
                WHERE rule_id=?1 AND version=?2 AND finished_at IS NOT NULL
                ORDER BY created_at DESC,id DESC LIMIT 3
             ) GROUP BY chat HAVING count(*)=3 AND chat IS NOT NULL",
        )?
        .query_row(params![row.id, row.version], |r| r.get(0))
        .optional()?;
    if let Some(chat) = chat
        && conversations::find_working(db, &row.id, Some(&chat))?.is_some()
    {
        return overlap(db, &row.id, &chat, details_visible).map(Some);
    }
    Ok(None)
}

// Read only the overlap reference from the checkpoint. Event and step payloads
// remain exclusive to authorized detail reads.
const HISTORY_COLUMNS: &str = "id,rule_id,version,status,actions,created_at,updated_at,finished_at,next_at,error,json_extract(cursor,'$.overlap')";

struct Summary {
    entry: HookRuleTriggering,
    error: Option<String>,
    chat: Option<String>,
}

fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<Summary> {
    let entry = HookRuleTriggering {
        id: columns::uuid(row, 0)?,
        rule_id: cairn_contracts::HookRuleId(columns::uuid(row, 1)?),
        version: row.get(2)?,
        status: columns::tag(row, 3)?,
        actions: row.get(4)?,
        overlap: None,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        finished_at: row.get(7)?,
        resumes_at: row.get(8)?,
        details_visible: false,
        error: None,
        event: None,
        steps: None,
    };
    Ok(Summary {
        entry,
        error: row.get(9)?,
        chat: row.get(10)?,
    })
}

// A bad stored field affects just its record. Propagate query and storage failures.
pub(super) fn unreadable_field(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::Utf8Error(..)
    )
}

fn load_details(db: &Db<'_>, id: &str, entry: &mut HookRuleTriggering) -> Result<()> {
    let event =
        db.0.prepare_cached("SELECT event FROM hook_rule_triggerings WHERE id=?")?
            .query_row([id], |row| columns::json::<Json>(row, 0));
    match event {
        Ok(event) => {
            entry.event = Some(cairn_contracts::HookRuleTriggeringEvent {
                hook: event["hook"].as_str().unwrap_or_default().to_owned(),
                instance_id: event["instanceId"]
                    .as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .map(cairn_contracts::PluginInstanceId),
                payload: event["payload"].clone(),
                received_at: event["receivedAt"].as_i64().unwrap_or_default(),
            });
        }
        Err(error) if unreadable_field(&error) => {
            tracing::warn!(triggering = id, "Unreadable rule event");
        }
        Err(error) => return Err(error.into()),
    }

    let mut statement = db.0.prepare_cached(
        "SELECT node_id,label,kind,status,input,result,error,attempts,started_at,finished_at \
         FROM hook_rule_steps WHERE triggering_id=? ORDER BY position",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok(cairn_contracts::HookRuleStep {
            node_id: row.get(0)?,
            label: row.get(1)?,
            kind: row.get(2)?,
            status: columns::tag(row, 3)?,
            input: columns::optional_json(row, 4)?,
            result: columns::optional_json(row, 5)?,
            error: row.get(6)?,
            attempts: row.get(7)?,
            started_at: row.get(8)?,
            finished_at: row.get(9)?,
        })
    })?;
    let mut steps = Vec::new();
    for step in rows {
        match step {
            Ok(step) => steps.push(step),
            Err(error) if unreadable_field(&error) => {
                tracing::warn!(triggering = id, "Unreadable rule step");
            }
            Err(error) => return Err(error.into()),
        }
    }
    entry.steps = Some(steps);
    Ok(())
}

const PAGE: usize = 50;

/// Details follow the execution agent of the version a triggering ran with.
fn visible_for(
    db: &Db<'_>,
    row: &RuleRow,
    version: u32,
    viewer: &super::super::Viewer,
) -> Result<bool> {
    match db.hook_rule_version(&row.id, version) {
        Ok(Some(saved)) => details_visible(db, row, &saved.definition, viewer),
        Ok(None) => Ok(false),
        Err(error) if unreadable_field(&error) => {
            tracing::warn!(rule = %row.id, version, "Cannot verify rule history access");
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn list(
    db: &Db<'_>,
    input: &cairn_contracts::ListHookRuleTriggeringsInput,
    viewer: &super::super::Viewer,
) -> Result<cairn_contracts::ListHookRuleTriggeringsOutput> {
    let rule = input.rule_id.to_string();
    let row = required(db.hook_rule(&rule)?, "Rule not found")?;
    // The cursor is the creation time and identity of the last triggering shown.
    let (before, after_id) = match input.cursor.as_deref() {
        Some(cursor) => {
            let (at, id) = cursor
                .split_once(':')
                .ok_or_else(|| Error::bad("Invalid triggering cursor."))?;
            let at = at
                .parse::<i64>()
                .map_err(|_| Error::bad("Invalid triggering cursor."))?;
            (at, id.to_owned())
        }
        None => (i64::MAX, String::new()),
    };

    let mut statement = db.0.prepare_cached(&format!(
        "SELECT {HISTORY_COLUMNS} FROM hook_rule_triggerings WHERE rule_id=?1 \
         AND (created_at,id)<(?2,?3) ORDER BY created_at DESC,id DESC"
    ))?;
    let mut rows = statement.query(params![rule, before, after_id])?;
    let mut visibility = std::collections::BTreeMap::new();
    let mut triggerings = Vec::new();
    let mut page_end = None;
    let mut next_cursor = None;

    while let Some(record) = rows.next()? {
        let Summary {
            mut entry,
            error,
            chat,
        } = match summary(record) {
            Ok(entry) => entry,
            Err(error) if unreadable_field(&error) => {
                tracing::warn!(%rule, "Skipping unreadable rule history entry");
                continue;
            }
            Err(error) => return Err(error.into()),
        };

        // Count only readable entries. Keep SQLite's original sort key for the cursor.
        if page_end.is_some() {
            next_cursor = page_end;
            break;
        }
        if triggerings.len() + 1 == PAGE {
            let id: String = record.get(0)?;
            page_end = Some(format!("{}:{id}", entry.created_at));
        }

        let version = entry.version;
        entry.details_visible = match visibility.get(&version) {
            Some(visible) => *visible,
            None => {
                let visible = visible_for(db, &row, version, viewer)?;
                visibility.insert(version, visible);
                visible
            }
        };
        if entry.details_visible {
            entry.error = error;
        }
        if let Some(chat) = chat {
            entry.overlap = Some(overlap(db, &rule, &chat, entry.details_visible)?);
        }
        triggerings.push(entry);
    }

    let without_effect: i64 =
        db.0.prepare_cached(
            "SELECT coalesce(sum(count),0) FROM hook_rule_quiet_hours WHERE rule_id=? AND hour>=?",
        )?
        .query_row(params![rule, now() / 3_600_000 - 23], |row| row.get(0))?;
    Ok(cairn_contracts::ListHookRuleTriggeringsOutput {
        triggerings,
        without_effect: u32::try_from(without_effect).unwrap_or(u32::MAX),
        next_cursor,
        not_admitted: Some(db.0.query_row(
            "SELECT coalesce(sum(not_admitted),0) FROM hook_rule_quiet_hours WHERE rule_id=? AND hour>=?",
            params![rule, now()/3_600_000 - 23], |row| row.get::<_, u32>(0),
        )?),
    })
}

pub(crate) struct RunHistory {
    pub(crate) runs: Vec<cairn_contracts::HookRuleRun>,
    /// The newest one kept that was not skipped, whatever the period.
    pub(crate) latest: Option<cairn_contracts::HookRuleRun>,
    /// Whether runs of the period may already have been forgotten.
    pub(crate) truncated: bool,
}

/// The triggerings of a rule kept for a period.
pub(crate) fn runs(db: &Db<'_>, rule: &RuleRow, from: i64, to: i64) -> Result<RunHistory> {
    // Finished without any effect but a launch skipped while a conversation still worked.
    const SKIPPED: &str = "CASE WHEN status='completed' AND json_valid(cursor) \
         THEN json_extract(cursor,'$.overlap') IS NOT NULL \
         AND actions=coalesce(json_extract(cursor,'$.skipped'),0) ELSE 0 END";

    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<cairn_contracts::HookRuleRun> {
        Ok(cairn_contracts::HookRuleRun {
            id: columns::uuid(row, 0)?,
            rule_id: cairn_contracts::HookRuleId(columns::uuid(row, 1)?),
            status: columns::tag(row, 2)?,
            created_at: row.get(3)?,
            finished_at: row.get(4)?,
            skipped: row.get(5)?,
        })
    }

    let columns = format!("id,rule_id,status,created_at,finished_at,{SKIPPED}");
    let collect = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<Vec<_>> {
        let mut found = Vec::new();
        let mut statement = db.0.prepare_cached(sql)?;
        let mut rows = statement.query(params)?;
        while let Some(row) = rows.next()? {
            match read(row) {
                Ok(run) => found.push(run),
                Err(error) if unreadable_field(&error) => {
                    tracing::warn!(rule = %rule.id, "Skipping unreadable rule history entry");
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(found)
    };
    let runs = collect(
        &format!(
            "SELECT {columns} FROM hook_rule_triggerings \
             WHERE rule_id=?1 AND created_at>=?2 AND created_at<?3"
        ),
        &[&rule.id, &from, &to],
    )?;
    let latest = collect(
        &format!(
            "SELECT {columns} FROM hook_rule_triggerings \
             WHERE rule_id=?1 AND NOT {SKIPPED} ORDER BY created_at DESC,id DESC LIMIT 1"
        ),
        &[&rule.id],
    )?
    .pop();

    // Finished triggerings older than the newest ones kept are pruned. An older one that still
    // works or waits stays, so the oldest entry of all says nothing about them.
    let (kept, oldest): (i64, Option<i64>) =
        db.0.prepare_cached(
            "SELECT count(*),min(created_at) FROM (SELECT created_at FROM hook_rule_triggerings \
             WHERE rule_id=?1 ORDER BY created_at DESC,id DESC LIMIT ?2)",
        )?
        .query_row(params![rule.id, super::KEPT], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let from = from.max(rule.created_at);
    Ok(RunHistory {
        runs,
        latest,
        truncated: kept >= super::KEPT && from < to && oldest.is_some_and(|oldest| oldest > from),
    })
}

pub(crate) fn get(
    db: &Db<'_>,
    id: &str,
    viewer: &super::super::Viewer,
) -> Result<cairn_contracts::HookRuleTriggering> {
    let (
        rule_id,
        Summary {
            mut entry,
            error,
            chat,
        },
    ) = required(
        db.0.prepare_cached(&format!(
            "SELECT {HISTORY_COLUMNS} FROM hook_rule_triggerings WHERE id=?"
        ))?
        .query_row([id], |row| Ok((row.get::<_, String>(1)?, summary(row)?)))
        .optional()?,
        "Triggering not found",
    )?;
    let rule = required(db.hook_rule(&rule_id)?, "Rule not found")?;
    entry.details_visible = visible_for(db, &rule, entry.version, viewer)?;
    if entry.details_visible {
        entry.error = error;
        load_details(db, id, &mut entry)?;
    }
    if let Some(chat) = chat {
        entry.overlap = Some(overlap(db, &rule_id, &chat, entry.details_visible)?);
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_guarded_clock_launch_skips_work_queued_after_planning() {
        launch_after_work_queued_after_planning(false, End::Complete).await;
    }

    #[tokio::test]
    async fn an_unless_rule_working_launch_skips_work_queued_after_planning() {
        launch_after_work_queued_after_planning(true, End::Complete).await;
    }

    #[tokio::test]
    async fn a_rule_stopped_after_a_skipped_launch_keeps_the_overlap() {
        launch_after_work_queued_after_planning(true, End::Stop).await;
    }

    #[tokio::test]
    async fn an_interrupted_tool_after_a_skipped_launch_keeps_the_overlap() {
        launch_after_work_queued_after_planning(true, End::InterruptedTool).await;
    }

    enum End {
        Complete,
        Stop,
        InterruptedTool,
    }

    /// The quick schedule's guard finishes the triggering. `unlessRuleWorking`
    /// continues it with a skipped result. Neither uses an hourly cap.
    async fn launch_after_work_queued_after_planning(unless_rule_working: bool, end: End) {
        use crate::run_fixture::DbRunFixture;

        let root = tempfile::tempdir().unwrap();
        let service = Arc::new(
            Service::new(crate::common::config(root.path()))
                .await
                .unwrap(),
        );
        let (acting, earlier_run) = service.store.transaction(move |db| {
            let rule = id();
            db.0.execute(
                "INSERT INTO hook_rules(id,creator_account_id,creator_owner,revision,version,created_at,updated_at)
                 VALUES(?1,'owner',1,'revision',1,1,1)",
                [&rule],
            )?;
            let start = json!({
                "type": "action", "id": "start",
                "action": {
                    "type": "startAgent", "agentId": crate::config::MAIN_AGENT_ID,
                    "prompt": { "type": "literal", "value": "Check in." },
                    "unlessRuleWorking": unless_rule_working,
                },
            });
            let steps = if unless_rule_working {
                json!([start])
            } else {
                json!([{
                    "type": "if", "id": "guard",
                    "condition": { "type": "not", "condition": { "type": "ruleConversationWorking" } },
                    "then": [start],
                    "otherwise": [],
                }])
            };
            let definition: cairn_contracts::HookRuleDefinition = serde_json::from_value(json!({
                "name": "Guarded schedule",
                "description": "",
                "executionAgentId": crate::config::MAIN_AGENT_ID,
                "trigger": { "type": "clock", "cron": "0 9 * * *", "timezone": "UTC" },
                "limits": cairn_contracts::HookRuleLimits::default(),
                "steps": steps,
            }))?;
            let node = match &definition.steps[0] {
                RuleNode::If { then, .. } => then[0].clone(),
                node => node.clone(),
            };
            let version = VersionRow {
                rule_id: rule.clone(),
                version: 1,
                definition,
                saved_by: "owner".into(),
                source: cairn_contracts::HookRuleSource::App,
                conversation_id: None,
                native_grant: json!({}),
                saved_at: 1,
            };
            db.insert_hook_rule_version(&version, &[])?;
            let triggering = db.insert_rule_triggering(&rule, 1, "clock:1", "{}", now())?.unwrap();
            let earlier_chat = id();
            db.save_conversation_boundary(&json!({ "id": earlier_chat }))?;
            db.add_run_fixture(&json!({
                "chatId": earlier_chat, "status": "succeeded", "createdAt": 1, "finishedAt": 2,
            }))?;
            db.0.execute(
                "INSERT INTO hook_rule_conversations(chat_id,creator_account_id,agent_id,rule_id,origin,created_at)
                 VALUES(?1,'owner',?2,?3,'{}',1)",
                params![earlier_chat, crate::config::MAIN_AGENT_ID, rule],
            )?;
            assert!(conversations::working_conversation(db, &rule)?.is_none());
            // The creator keeps detail and chat read access after losing agent use.
            let row = db.hook_rule(&rule)?.unwrap();
            let creator = crate::rules::Viewer { account: Some(row.creator_account_id.clone()), owner: false };
            let visible = details_visible(db, &row, &version.definition, &creator)?;
            assert!(!db.member_uses_agent(&row.creator_account_id, crate::config::MAIN_AGENT_ID)?);
            assert_eq!(overlap(db, &rule, &earlier_chat, visible)?.conversation_id, uuid::Uuid::parse_str(&earlier_chat).ok());
            assert!(blocked(db, &row, &version)?.is_none());
            Ok((Act {
                triggering: db.hook_triggering(&triggering)?.unwrap(),
                row,
                version,
                node,
                position: 0,
                cursor: Cursor::default(),
                input: json!({ "agentId": crate::config::MAIN_AGENT_ID, "prompt": "Check in." }),
            }, earlier_chat))
        }).await.unwrap();
        let rule = acting.row.id.clone();
        let triggering = acting.triggering.id.clone();
        let RuleNode::Action { action, .. } = &acting.node else {
            unreachable!()
        };
        conversations::prepare(&service, &acting.row, action, &acting.input)
            .await
            .unwrap();

        // The plan selected StartAgent while the prior chat was idle. A
        // separate writer queues its next turn before this start can commit.
        service
            .store
            .transaction(move |db| {
                db.change_run(
                    &earlier_run,
                    crate::runs::RunChanges {
                        status: Some(crate::run_status::RunStatus::Queued),
                        finished_at: Some(None),
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let step = act(&service, acting).await.unwrap();
        assert_eq!(matches!(step, Step::Continue), unless_rule_working);
        let (rule, triggering) = service
            .store
            .read(move |db| {
                let origins: i64 = db.0.query_row(
                    "SELECT count(*) FROM hook_rule_conversations WHERE rule_id=?",
                    [&rule],
                    |row| row.get(0),
                )?;
                assert_eq!(origins, 1);
                let counted: i64 = db.0.query_row(
                    "SELECT count(*) FROM hook_rule_conversation_counts WHERE rule_id=?",
                    [&rule],
                    |row| row.get(0),
                )?;
                assert_eq!(counted, 0);
                let receipts: i64 = db.0.query_row(
                    "SELECT count(*) FROM hook_rule_receipts WHERE rule_id=? AND counted_at IS NOT NULL",
                    [&rule],
                    |row| row.get(0),
                )?;
                assert_eq!(receipts, 0);

                let current = db.hook_triggering(&triggering)?;
                if !unless_rule_working {
                    let current = current.unwrap();
                    assert_eq!(current.status, HookRuleTriggeringStatus::Completed);
                    assert!(current.cursor.overlap.is_some());
                    return Ok((rule, None));
                }
                let current = current.unwrap();
                assert_eq!(current.status, HookRuleTriggeringStatus::Running);
                assert_eq!((current.actions, current.cursor.skipped), (1, 1));
                assert!(current.counted_at.is_none());
                let result: String = db.0.query_row(
                    "SELECT result FROM hook_rule_steps WHERE triggering_id=? AND status='completed'",
                    [&triggering],
                    |row| row.get(0),
                )?;
                assert_eq!(result, r#"{"skipped":true,"started":false}"#);
                Ok((rule, Some(current)))
            })
            .await
            .unwrap();

        if let Some(current) = triggering {
            let id = current.id.clone();
            let overlap = current.cursor.overlap.clone().unwrap();
            let expected = match end {
                End::Complete => {
                    finish(&service, current, HookRuleTriggeringStatus::Completed, None)
                        .await
                        .unwrap();
                    HookRuleTriggeringStatus::Completed
                }
                End::Stop => {
                    let rule = rule.clone();
                    service
                        .store
                        .transaction(move |db| super::super::stop_rule(db, &rule, "Disabled."))
                        .await
                        .unwrap();
                    HookRuleTriggeringStatus::Stopped
                }
                End::InterruptedTool => {
                    service.store.transaction(move |db| {
                        db.0.execute(
                            "UPDATE hook_rule_triggerings SET in_flight=1,lease_until=1,actions=2,tool_calls=1 WHERE id=?",
                            [&current.id],
                        )?;
                        Ok(())
                    }).await.unwrap();
                    assert!(
                        intake::claim(&service, 1, &HashSet::new())
                            .await
                            .unwrap()
                            .is_empty()
                    );
                    HookRuleTriggeringStatus::Failed
                }
            };
            service
                .store
                .read(move |db| {
                    let saved = db.hook_triggering(&id)?.unwrap();
                    assert_eq!(saved.cursor.overlap, Some(overlap));
                    assert_eq!(saved.status, expected);
                    let quiet: i64 = db.0.query_row(
                        "SELECT coalesce(sum(count),0) FROM hook_rule_quiet_hours WHERE rule_id=?",
                        [&rule],
                        |row| row.get(0),
                    )?;
                    assert_eq!(quiet, 0);
                    Ok(())
                })
                .await
                .unwrap();
        }
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn member_work_leaves_executor_capacity_for_owner_rules() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        service.store.transaction(|db| {
            for (rule, owner) in [("member", false), ("owner", true)] {
                db.0.execute(
                    "INSERT INTO hook_rules(id,creator_account_id,creator_owner,revision,version,created_at,updated_at) \
                     VALUES(?1,?1,?2,'revision',1,1,1)", params![rule, owner],
                )?;
            }
            for index in 0..50 {
                db.0.execute(
                    "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,created_at,updated_at) \
                     VALUES(?1,'member',1,?1,'{}','running','{}',0,0,0,1,1,1)",
                    [format!("member-{index}")],
                )?;
            }
            Ok(())
        }).await.unwrap();
        let first = claim(&service, PARALLEL, &HashSet::new()).await.unwrap();
        assert_eq!(first.len(), 1);
        service.store.transaction(|db| {
            db.0.execute(
                "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,created_at,updated_at) \
                 VALUES('owner-triggering','owner',1,'owner-event','{}','running','{}',0,0,0,0,2,2)", [],
            )?;
            Ok(())
        }).await.unwrap();
        assert_eq!(
            claim(&service, PARALLEL - first.len(), &HashSet::new())
                .await
                .unwrap(),
            [("owner-triggering".to_owned(), "owner".to_owned())]
        );
        // More old member work cannot take the reserved slots on a later pass.
        assert!(
            claim(&service, PARALLEL, &HashSet::new())
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn rules_not_yet_served_precede_an_older_rules_next_action() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        service.store.transaction(|db| {
            for index in 0..9 {
                let rule = format!("rule-{index}");
                db.0.execute(
                    "INSERT INTO hook_rules(id,creator_account_id,creator_owner,revision,version,created_at,updated_at) \
                     VALUES(?1,'owner',1,'revision',1,1,1)", [&rule],
                )?;
                db.0.execute(
                    "INSERT INTO hook_rule_triggerings(id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,created_at,updated_at) \
                     VALUES(?1,?2,1,?1,'{}','running','{}',0,0,0,0,1,1)",
                    params![format!("triggering-{index}"), rule],
                )?;
            }
            Ok(())
        }).await.unwrap();
        let first = claim(&service, PARALLEL, &HashSet::new()).await.unwrap();
        assert_eq!(first.len(), 8);
        service
            .store
            .transaction(|db| {
                db.0.execute("UPDATE hook_rule_triggerings SET lease_until=NULL", [])?;
                Ok(())
            })
            .await
            .unwrap();
        let second = claim(&service, PARALLEL, &HashSet::new()).await.unwrap();
        assert_eq!(second[0].1, "rule-8", "Older work took every slot again.");
    }

    #[test]
    fn only_explicit_safe_replies_or_known_pre_call_refusals_are_retryable() {
        for status in [408, 429, 500, 503, 504] {
            let reply = pre_call_failure(Error::new(status, "not invoked")).unwrap();
            assert_eq!(tool_outcome(&reply), ToolOutcome::Retry(0.0));
        }
        for status in [400, 401, 403, 404, 409, 502] {
            assert!(pre_call_failure(Error::new(status, "permanent refusal")).is_err());
        }
        assert_eq!(
            tool_outcome(&json!({"ok": false, "status": 429, "retryable": false})),
            ToolOutcome::Failed("The plugin reported a failure.")
        );
        assert_eq!(
            tool_outcome(&json!({"ok": true, "error": "domain data"})),
            ToolOutcome::Success
        );
        assert_eq!(
            tool_outcome(&json!({"retryAfter": -1})),
            ToolOutcome::Failed("The plugin returned an invalid retry delay.")
        );
    }

    #[test]
    fn retry_after_accepts_numeric_headers_and_http_dates() {
        assert_eq!(retry_delay(&json!("3600")), Some(3600.0));
        assert_eq!(
            retry_delay(&json!("Sun, 06 Nov 1994 08:49:37 GMT")),
            Some(0.0)
        );
        assert_eq!(retry_delay(&json!("not a date")), None);
        assert_eq!(retry_delay(&json!("NaN")), None);
        assert_eq!(retry_delay(&json!("inf")), None);
    }
}
