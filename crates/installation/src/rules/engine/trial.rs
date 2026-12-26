//! What a rule would do with events, without doing it: the planner that runs a
//! triggering, on a triggering that is never stored. Nothing here writes, calls a tool
//! or reaches a conversation.
use super::{
    steps::{Mode, Plan},
    *,
};
use crate::rules::validation::Creator;
use cairn_contracts::{
    HookRuleDefinition, HookRuleTrial, HookRuleTrialAction, HookRuleTrialOutcome,
    HookRuleTrialSource, HookRuleTrigger, HookRuleTriggeringEvent, PluginInstanceId,
    TryHookRuleOutput,
};
use conversations::Stored;
use std::time::Duration;

/// Events tried, among those kept from the source and those that rules received.
const EVENTS: usize = 20;
/// Received events looked at, since the agent may not receive some of them.
const HISTORY: usize = 100;
const OCCURRENCES: usize = 3;
const ACTIONS: usize = 50;
/// After this long, the remaining events are left out.
const PATIENCE: Duration = Duration::from_secs(15);
/// Trials running at once; live rules keep the other code workers.
const TRIALS: usize = 2;
/// A tool result holds 1 MiB, and `execute` returns the answer twice, once as escaped text
/// that may double its size.
const MAX_BYTES: usize = 320 * 1024;

pub(crate) struct Trials(tokio::sync::Semaphore);

impl Default for Trials {
    fn default() -> Self {
        Self(tokio::sync::Semaphore::new(TRIALS))
    }
}

pub(crate) struct Trying {
    pub(crate) definition: HookRuleDefinition,
    /// The rule being edited, whose remembered values and conversations count.
    pub(crate) rule: Option<String>,
    /// Whose events count; an agent of the installation reads those of everyone.
    pub(crate) creator: Option<String>,
    pub(crate) creator_owner: bool,
}

struct Candidate {
    source: HookRuleTrialSource,
    event: Json,
}

impl Candidate {
    fn received_at(&self) -> i64 {
        self.event["receivedAt"].as_i64().unwrap_or_default()
    }
}

pub(crate) async fn run(s: &Service, trying: Trying) -> Result<TryHookRuleOutput> {
    let _turn = s.rules.trials.0.try_acquire().map_err(|_| {
        Error::too_many_requests("Other rules are being tried. Try again in a moment.")
    })?;
    let started = Instant::now();
    let rule = trying.rule.clone().unwrap_or_else(id);
    let values = {
        let rule = rule.clone();
        s.store.read(move |db| db.hook_rule_values(&rule)).await?
    };
    let mut output = TryHookRuleOutput {
        trials: Vec::new(),
        withheld: 0,
        truncated: false,
    };
    let mut bytes = 0;

    for candidate in candidates(s, &trying).await? {
        if output.trials.len() == EVENTS {
            break;
        }

        if started.elapsed() > PATIENCE {
            output.truncated = true;
            break;
        }

        // The same check as a delivery: what the agent may not receive is not shown.
        if let HookRuleTrigger::Plugin { instance_id, hook } = &trying.definition.trigger {
            let agent = trying.definition.execution_agent_id.to_string();
            let instance = instance_id.to_string();
            let authorized = crate::plugins::grant_authorization::authorize_hook_delivery(
                s,
                &agent,
                &instance,
                hook,
                &candidate.event["payload"],
            );
            let left = PATIENCE.saturating_sub(started.elapsed());
            if !matches!(tokio::time::timeout(left, authorized).await, Ok(Ok(()))) {
                output.withheld += 1;
                continue;
            }
        }
        if matches!(trying.definition.trigger, HookRuleTrigger::Cairn { .. })
            && !receives(s, &trying, &candidate.event).await?
        {
            output.withheld += 1;
            continue;
        }

        let left = PATIENCE.saturating_sub(started.elapsed());
        let attempt = attempt(s, &trying, &rule, candidate, values.clone());
        let Ok(trial) = tokio::time::timeout(left, attempt).await else {
            output.truncated = true;
            break;
        };
        let trial = trial?;
        let size = serde_json::to_vec(&trial)?.len();
        if bytes + size > MAX_BYTES {
            // A smaller answer may still fit.
            output.truncated = true;
            continue;
        }

        bytes += size;
        output.trials.push(trial);
    }

    Ok(output)
}

/// A rule receives what happens in its creator's conversations while they keep access to
/// the conversation's agent. An agent of the installation is no creator yet: only what
/// happened in a conversation that is gone is kept from it.
async fn receives(s: &Service, trying: &Trying, event: &Json) -> Result<bool> {
    let creator = creator(trying);
    let chat = event["cairn"]["conversationId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    s.store
        .read(move |db| match (db.conversation(&chat)?, creator) {
            (Some(chat), Some(creator)) => creator.uses_agent(db, &chat.agent_id),
            (Some(_), None) => Ok(true),
            (None, _) => Ok(false),
        })
        .await
}

fn creator(trying: &Trying) -> Option<Creator> {
    trying.creator.clone().map(|account| Creator {
        account,
        owner: trying.creator_owner,
    })
}

async fn candidates(s: &Service, trying: &Trying) -> Result<Vec<Candidate>> {
    let (hook, instance) = match &trying.definition.trigger {
        HookRuleTrigger::Clock { cron, at, timezone } => {
            let times = match (cron, at) {
                (Some(cron), _) => {
                    crate::service::next_occurrences(cron, timezone, now(), OCCURRENCES)?
                }
                (None, Some(at)) if *at > now() => vec![*at],
                (None, _) => Vec::new(),
            };
            return times
                .into_iter()
                .map(|at| {
                    Ok(Candidate {
                        source: HookRuleTrialSource::Upcoming,
                        event: clock::clock_event(&id(), Some(at), at, timezone, false, 0)?,
                    })
                })
                .collect();
        }
        HookRuleTrigger::Plugin { instance_id, hook } => {
            (hook.clone(), Some(instance_id.to_string()))
        }
        HookRuleTrigger::Cairn { hook } => (hook.key().to_owned(), None),
    };

    let creator = trying.creator.clone();
    let (samples, history) = {
        let (hook, instance) = (hook.clone(), instance.clone());
        s.store
            .read(move |db| {
                let samples = match &instance {
                    Some(instance) => db.hook_samples(instance, &hook, now())?,
                    None => Vec::new(),
                };
                Ok((
                    samples,
                    history(db, creator.as_deref(), &hook, instance.as_deref())?,
                ))
            })
            .await?
    };
    let fields = match &instance {
        Some(instance) => payload_fields(s, instance, &hook).await?,
        None => Vec::new(),
    };

    let mut found: Vec<Candidate> = samples
        .into_iter()
        .map(|sample| Candidate {
            source: HookRuleTrialSource::Recent,
            event: json!({
                "id": id(),
                "hook": hook,
                "instanceId": instance,
                "payload": sample.payload,
                "receivedAt": sample.received_at,
                "payloadFields": fields,
            }),
        })
        .collect();
    // An event kept both ways is one event, though several can say the same.
    let mut unmatched: Vec<Json> = found
        .iter()
        .map(|sample| sample.event["payload"].clone())
        .collect();
    for event in history {
        if let Some(same) = unmatched
            .iter()
            .position(|payload| *payload == event["payload"])
        {
            unmatched.swap_remove(same);
            continue;
        }
        found.push(Candidate {
            source: HookRuleTrialSource::History,
            event,
        });
    }

    found.sort_by_key(|candidate| std::cmp::Reverse(candidate.received_at()));
    Ok(found)
}

/// The events these rules already reacted to, once each: their creator may read them.
fn history(
    db: &Db<'_>,
    creator: Option<&str>,
    hook: &str,
    instance: Option<&str>,
) -> Result<Vec<Json>> {
    let mut statement = db.0.prepare_cached(
        "SELECT t.event FROM hook_rule_triggerings t JOIN hook_rules r ON r.id=t.rule_id \
         WHERE (?1 IS NULL OR r.creator_account_id=?1) AND json_extract(t.event,'$.hook')=?2 \
         AND json_extract(t.event,'$.instanceId') IS ?3 \
         GROUP BY t.event_id ORDER BY max(t.created_at) DESC LIMIT ?4",
    )?;
    let rows = statement.query_map(params![creator, hook, instance, HISTORY as i64], |row| {
        crate::store::columns::json::<Json>(row, 0)
    })?;
    let mut events = Vec::new();
    for row in rows {
        match row {
            Ok(event) => events.push(event),
            // One unreadable event does not hide the others.
            Err(error) if steps::unreadable_field(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(events)
}

async fn attempt(
    s: &Service,
    trying: &Trying,
    rule: &str,
    candidate: Candidate,
    mut values: Map<String, Json>,
) -> Result<HookRuleTrial> {
    let event = &candidate.event;
    let mut trial = HookRuleTrial {
        source: candidate.source,
        event: HookRuleTriggeringEvent {
            hook: event["hook"].as_str().unwrap_or_default().to_owned(),
            instance_id: event["instanceId"]
                .as_str()
                .and_then(|id| uuid::Uuid::parse_str(id).ok())
                .map(PluginInstanceId),
            payload: event["payload"].clone(),
            received_at: candidate.received_at(),
        },
        outcome: HookRuleTrialOutcome::Nothing,
        actions: Vec::new(),
        continues: false,
        error: None,
    };
    let mut triggering = Triggering {
        id: id(),
        rule_id: rule.to_owned(),
        version: 1,
        event: candidate.event.clone(),
        status: HookRuleTriggeringStatus::Running,
        cursor: Cursor::default(),
        pending: None,
        in_flight: false,
        actions: 0,
        tool_calls: 0,
        counted_at: None,
        verify: false,
        verify_since: None,
        created_at: candidate.received_at(),
    };
    // An action that would have changed the conversations leaves their state unknown.
    let mut unsure = false;
    let mut stored = Vec::new();
    let mut skipped = false;

    loop {
        let plan = steps::plan_next(
            s,
            &trying.definition,
            &triggering,
            trying.creator.as_deref().unwrap_or_default(),
            values.clone(),
            Mode::Trial { unsure },
        )
        .await?;
        let acting = match plan {
            Plan::Done => break,
            Plan::Overlap(_) => {
                skipped = true;
                break;
            }
            Plan::Fail(error) if error.contains(steps::UNKNOWN_RESULT) => {
                trial.continues = true;
                break;
            }
            Plan::Fail(error) => {
                trial.error = Some(error);
                break;
            }
            Plan::Act(_) if trial.actions.len() == ACTIONS => {
                trial.continues = true;
                break;
            }
            Plan::Act(acting) => *acting,
        };
        let RuleNode::Action { id, label, action } = &acting.node else {
            return Err(Error::internal("The interpreter stopped on a block."));
        };

        // Whether one of its conversations works depends on what the trial did not do.
        if unsure
            && matches!(
                action,
                RuleAction::StartAgent {
                    unless_rule_working: true,
                    ..
                }
            )
        {
            trial.continues = true;
            break;
        }

        let mut act = true;
        let result = match action {
            RuleAction::StartAgent {
                unless_rule_working: true,
                ..
            } if working(s, rule).await? => {
                act = false;
                skipped = true;
                Ok(json!({ "started": false, "skipped": true }))
            }
            _ if let Some(problem) = conversations::too_many_authors(&acting.cursor) => {
                Err(problem)
            }
            RuleAction::StoreValue {
                scope: RuleValueScope::Rule,
                name,
                ..
            } => match steps::rememberable(&acting.node, &acting.input) {
                Ok(()) => {
                    values.insert(name.clone(), acting.input.clone());
                    steps::values_problem(&values, trying.definition.handler.is_some())?
                        .map(|()| acting.input.clone())
                }
                Err(error) => Err(error),
            },
            RuleAction::Wait { .. } => steps::wait_seconds(&acting.node, &acting.input).map(
                |seconds| json!({ "resumesAt": triggering.created_at + (seconds * 1000.0) as i64 }),
            ),
            RuleAction::CallTool {
                instance_id, tool, ..
            } => {
                let instance = instance_id.to_string();
                match steps::callable(s, &instance, tool, &acting.input).await {
                    Ok(_) => Ok(steps::unknown_result()),
                    Err(error) if error.status < 500 => Err(error.message),
                    Err(error) => return Err(error),
                }
            }
            _ => match foreseen(
                s,
                trying,
                &triggering.event,
                unsure,
                action,
                &acting.input,
                &stored,
            )
            .await?
            {
                Ok(Some(silent)) => {
                    act = false;
                    Ok(silent)
                }
                // It changes neither which conversations there are nor whether they work.
                Ok(None) if let RuleAction::StoreValue { name, .. } = action => {
                    let value = &acting.input["value"];
                    stored.push(Stored {
                        key: acting.input["key"].as_str().unwrap_or_default().to_owned(),
                        name: name.clone(),
                        bytes: value.to_string().len(),
                    });
                    Ok(value.clone())
                }
                Ok(None) => {
                    unsure = true;
                    Ok(steps::unknown_result())
                }
                Err(error) => Err(error),
            },
        };
        if act {
            trial
                .actions
                .push(described(id, label, action, &acting.input));
        }

        let result = match result {
            Ok(result) => result,
            Err(error) => {
                trial.error = Some(error);
                break;
            }
        };
        triggering.cursor = acting.cursor;
        triggering.cursor.steps.insert(id.clone(), result);
        triggering.actions += 1;
    }

    trial.outcome = if trial.error.is_some() {
        HookRuleTrialOutcome::Failed
    } else if !trial.actions.is_empty() {
        HookRuleTrialOutcome::Acts
    } else if skipped {
        HookRuleTrialOutcome::Overlap
    } else if trial.continues {
        HookRuleTrialOutcome::Unknown
    } else {
        HookRuleTrialOutcome::Nothing
    };
    Ok(trial)
}

/// What an action on conversations would meet: its error, or its result when it would send
/// nothing. Which conversation a key names is known for a creator, until the trial supposes
/// that an action changed them.
async fn foreseen(
    s: &Service,
    trying: &Trying,
    event: &Json,
    unsure: bool,
    action: &RuleAction,
    input: &Json,
    stored: &[Stored],
) -> Result<std::result::Result<Option<Json>, String>> {
    let depth = conversations::chain_depth(event).saturating_add(1);
    if let Err(error) = conversations::admissible(depth, action, input) {
        return Ok(Err(error.message));
    }

    let met = match creator(trying).filter(|_| !unsure) {
        Some(creator) => {
            let (action, input, stored) = (action.clone(), input.clone(), stored.to_vec());
            let met = s
                .store
                .read(move |db| conversations::foreseen(db, &creator, &action, &input, &stored))
                .await;
            match met {
                Ok(silent) => Ok(silent),
                Err(error) if error.status < 500 => Err(error.message),
                Err(error) => return Err(error),
            }
        }
        None => Ok(None),
    };

    // A repeated start is recognized before its text is read.
    let repeated = matches!(&met, Ok(Some(silent)) if silent["duplicate"] == true);
    if !repeated && let Err(error) = sendable(action, input) {
        return Ok(Err(error));
    }
    Ok(met)
}

/// The checks of the engine on what it sends or remembers.
fn sendable(action: &RuleAction, input: &Json) -> std::result::Result<(), String> {
    match action {
        RuleAction::StartAgent { .. } => conversations::text_input(input, "prompt", "prompt"),
        RuleAction::SteerConversation { .. } => {
            conversations::text_input(input, "message", "message")
        }
        RuleAction::StoreValue { .. } => conversations::encoded_value(&input["value"]),
        _ => return Ok(()),
    }
    .map(drop)
    .map_err(|error| error.message)
}

async fn working(s: &Service, rule: &str) -> Result<bool> {
    let rule = rule.to_owned();
    s.store
        .read(move |db| Ok(conversations::working_conversation(db, &rule)?.is_some()))
        .await
}

fn described(id: &str, label: &str, action: &RuleAction, input: &Json) -> HookRuleTrialAction {
    let mut described = HookRuleTrialAction {
        node_id: id.to_owned(),
        label: label.to_owned(),
        kind: action_kind(action).into(),
        input: input.clone(),
        agent_id: None,
        project_id: None,
        instance_id: None,
        tool: None,
    };
    match action {
        RuleAction::StartAgent {
            agent_id,
            project_id,
            ..
        } => {
            described.agent_id = Some(*agent_id);
            described.project_id = *project_id;
        }
        RuleAction::CallTool {
            instance_id, tool, ..
        } => {
            described.instance_id = Some(*instance_id);
            described.tool = Some(tool.clone());
        }
        _ => {}
    }
    described
}
