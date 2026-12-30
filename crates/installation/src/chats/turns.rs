use super::*;

pub(super) fn acknowledge(db: &Db<'_>, chat_id: &str, message_id: &str) -> Result<()> {
    let Some(mut chat) = db.conversation(chat_id)? else {
        return Ok(());
    };
    let Some(mut message) = find_message(db, chat_id, message_id)? else {
        return Ok(());
    };
    let settled =
        message.status == MessageStatus::Delivered || message.status == MessageStatus::Cancelled;
    if settled || chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Ok(());
    }
    message.status = MessageStatus::Delivered;
    db.save_message(&message)?;
    db.delete(&retained_followup_key(&message.id))?;
    crate::rules::engine::conversations::delivered_input(db, chat_id, chat_id, message_id)?;
    let private = db.private_answer_message(message_id)?;
    if let Some(question_id) = message.question_id.as_deref()
        && let Some(mut question) = db.question(chat_id, question_id)?
    {
        question.blocking = false;
        question.status = QuestionStatus::Answered;
        db.save_question(&question)?;
    }
    let text = if private {
        PRIVATE_ANSWER_TEXT
    } else {
        &message.text
    };
    let mut payload = serde_json::to_value(UserMessageEvent {
        message_id,
        question_id: message.question_id.as_deref(),
        text,
        attachments: &message.attachments,
        created_at: message.created_at,
        plan: message.plan,
    })?;
    let execution = db.0.prepare_cached(
        "SELECT json_extract(boundary,'$.chatExecution.messageId'),provider FROM conversation_executions WHERE chat_id=?",
    )?
    .query_row([chat_id], |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)))
    .optional()?;
    if let Some((turn, provider)) = execution {
        if let Some(turn) = turn {
            payload["turnMessageId"] = turn.into();
        }
        if message.mode == MessageMode::Steer
            && message.question_id.is_none()
            && let Some(provider) = provider.and_then(|name| Provider::parse(&name).ok())
        {
            payload["receivedBy"] = provider.label().into();
        }
    }
    db.event(chat_id, &EventKind::ChatUser, text, Some(&payload))?;
    touch(&mut chat);
    db.save_conversation(&chat)?;
    Ok(())
}

/// Recheck preparation against the currently selected execution.
pub(super) fn same_turn(expected: &Value, current: &Value) -> bool {
    expected["chatId"] == current["chatId"]
        && expected["status"] == current["status"]
        && expected["recoveryPending"] == current["recoveryPending"]
        && crate::waits::execution_id(expected) == crate::waits::execution_id(current)
        && expected["environmentAdmissionRevision"] == current["environmentAdmissionRevision"]
}

pub(super) fn steering_run(db: &Db<'_>, expected: &Value) -> Result<Option<Value>> {
    let id = text(expected, "chatId");
    let current = db.run(id)?;
    let unchanged = current
        .as_ref()
        .is_some_and(|current| same_turn(expected, current));
    let message = crate::waits::execution_id(expected).as_str();
    if !unchanged || RunCheckpoint::held_steering_blocked_in(db, id, message, now())? {
        return Ok(None);
    }
    // A stop to resume a wait keeps its delivery fence even if a pause or new
    // input intervenes. Ordinary paused turns still accept questionnaire input.
    if let Some(run) = &current
        && !run["cancelRequestedAt"].is_null()
        && let Some(chat) = db.conversation(id)?
        && (!chat.paused || continuation::stopping_for_wait(db, &chat, run)?)
    {
        return Ok(None);
    }
    Ok(current)
}

/// Selects compatible messages without claiming input that may be omitted from
/// the inbox. A later turn can still honor its own agent settings or plan mode.
pub(super) fn steering_candidates(
    db: &Db<'_>,
    chat_id: &str,
    paused: bool,
    run: &Value,
) -> Result<Vec<Value>> {
    let delivering = &run["chatExecution"]["messageId"];
    if conversation(db, chat_id)
        .is_ok_and(|chat| chat.lifecycle != cairn_contracts::ConversationLifecycle::Active)
    {
        return Ok(Vec::new());
    }
    let held = held_answers(db, chat_id, paused)?;
    let mut steering = Vec::new();
    let mut checkpoint = None;
    for mut message in db.conversation_messages(chat_id)? {
        let pending =
            message.status == MessageStatus::Queued || message.status == MessageStatus::Sending;
        // Answers to questions still flow while the chat is paused.
        let deliverable = !paused || (message.question_id.is_some() && !held.contains(&message.id));
        if deliverable
            && pending
            && message.id.as_str() != delivering.as_str().unwrap_or("")
            && steering_fits_turn(db, &message, run)?
        {
            message.status = MessageStatus::Sending;
            if message.text.contains('$') {
                let selected = &run["snapshot"]["skills"];
                let mut input = with_invoked_skills(&message.text, selected);
                let requested = manual_mentions(selected, &message);
                if !requested.is_empty()
                    && crate::conversation_writers::person(db, chat_id, &message.id)?.is_some()
                {
                    if checkpoint.is_none() {
                        checkpoint = RunCheckpoint::load_in(db, chat_id)?;
                    }
                    let Some(prepared) = checkpoint.as_ref().and_then(|saved| saved.prepared())
                    else {
                        break;
                    };
                    // A shared refresh can move even an unchanged revision to a
                    // different slot. Wait for the new layout to be published.
                    let installed = &prepared["skills"];
                    if prepared["isolated"] == false
                        && !crate::skills::same_selection(selected, installed)
                    {
                        break;
                    }
                    let Some(annotated) = manual_invocation(&input, &requested, installed) else {
                        break;
                    };
                    input = annotated;
                }
                message.text = input;
            }
            message.answers = None;
            steering.push(serde_json::to_value(message)?);
        }
    }
    Ok(steering)
}

/// Mark only the inbox prefix that is about to be written. The caller has
/// already prepared it and confirmed that the same execution can receive it.
pub(super) fn claim_steering(
    db: &Db<'_>,
    chat_id: &str,
    run: &Value,
    selected: &[Value],
) -> Result<Option<Vec<String>>> {
    let chat = conversation(db, chat_id)?;
    let current = steering_candidates(db, chat_id, chat.paused, run)?;
    if !current.starts_with(selected) {
        return Ok(None);
    }
    let mut newly_claimed = Vec::new();
    for message in selected {
        let id = text(message, "id");
        let mut pending = find_message(db, chat_id, id)?
            .ok_or_else(|| Error::conflict("A selected steering message disappeared."))?;
        if pending.status == MessageStatus::Queued {
            pending.status = MessageStatus::Sending;
            db.save_message(&pending)?;
            newly_claimed.push(id.to_owned());
        }
    }
    Ok(Some(newly_claimed))
}

fn cancel_uncertain_message(db: &Db<'_>, chat_id: &str, message: &mut Message) -> Result<()> {
    message.status = MessageStatus::Cancelled;
    db.save_message(message)?;
    if let Some(question_id) = message.question_id.as_deref()
        && let Some(mut question) = db.question(chat_id, question_id)?
        && question.status == QuestionStatus::Answering
        && question.message_id.as_deref() == Some(message.id.as_str())
    {
        question.status = QuestionStatus::Cancelled;
        question.blocking = false;
        db.save_question(&question)?;
    }
    Ok(())
}

/// Requeues messages left sending by an interrupted turn and returns the next one.
pub(super) fn next_queued(db: &Db<'_>, chat_id: &str) -> Result<Option<Value>> {
    let chat = conversation(db, chat_id)?;
    let wait_run = if chat.wakeup.is_some() {
        db.run(&chat.id)?
    } else {
        None
    };
    // Retirement can restore a wait after the scheduler reads the conversation.
    if let Some(run) = &wait_run
        && (continuation::retirement_blocks_wait(db, &chat, run)?
            || continuation::takeover_pending(db, &chat, run)?)
    {
        return Ok(None);
    }
    let guarded_success = db
        .run_state(&chat.id)?
        .is_some_and(|run| run.status == RunStatus::Succeeded)
        && RunCheckpoint::native_replay_refused_in(db, &chat.id)?;
    let mut messages = db.conversation_messages(chat_id)?;
    for message in &mut messages {
        if message.status == MessageStatus::Sending {
            if guarded_success {
                cancel_uncertain_message(db, chat_id, message)?;
            } else {
                message.status = MessageStatus::Queued;
                db.save_message(message)?;
            }
        }
    }
    if guarded_success && continuation::holds_queue(db, &chat, wait_run.as_ref())? {
        return Ok(None);
    }
    let held = held_answers(db, chat_id, chat.paused)?;
    messages
        .into_iter()
        .find(|message| {
            message.status == MessageStatus::Queued
                && (!chat.paused || (message.question_id.is_some() && !held.contains(&message.id)))
        })
        .map(serde_json::to_value)
        .transpose()
        .map_err(Into::into)
}

/// A chat whose last turn did not succeed returns what it never delivered, unless a
/// deletion cancelled it.
pub(super) fn needs_attention(chat: &Conversation, run: Option<&Value>) -> bool {
    run.is_some_and(|run| run["status"] != RunStatus::Succeeded)
        && !chat.cancelled_by_deletion
        && !chat.environment_expired
}

/// What a turn that did not succeed never delivered: its own message and ordinary messages
/// written before it ended, or before Stop was pressed. Messages written since start the
/// next turn. A person's messages certainly never delivered go back to them (`returning`).
/// Everything else is `held` behind a pause, as every failure did before: messages from
/// rules and agents, which have no composer to go back to, questionnaire answers, and a turn
/// message the agent may have received. A compaction carries no message.
#[derive(Default)]
pub(super) struct Unsent {
    pub(super) returning: Vec<(Message, String)>,
    pub(super) held: Vec<Message>,
    cancelled: Vec<Message>,
}

/// Latest timestamp attributable to the stopped turn's input. A message at a
/// retained environment deadline already belongs to the next turn.
pub(super) fn turn_end(db: &Db<'_>, run: &Value) -> Result<i64> {
    let ended = [
        run["cancelRequestedAt"].as_i64(),
        run["finishedAt"].as_i64(),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(0);
    Ok(
        RunCheckpoint::retained_input_deadline_in(db, text(run, "chatId"))?
            .map_or(ended, |deadline| ended.min(deadline.saturating_sub(1))),
    )
}

/// Old controllers may have stopped before delivery without writing a
/// refusal. Keep that input held. On explicit queue resume, select the live
/// message (including edits) instead of replaying a frozen, sessionless turn.
fn interrupted_native_start(run: &Value, saved: &RunCheckpoint) -> bool {
    let turn = run["chatExecution"]["messageId"].as_str();
    if run["sessionId"].is_string()
        || !matches!(
            RunStatus::of(run),
            Some(RunStatus::Failed | RunStatus::Cancelled)
        )
        || run["recoveryPending"] == true
        || turn.is_none()
        || saved.wait_launch_claimed(run)
        || saved.native_replay_refused()
    {
        return false;
    }
    if !saved.launched() {
        return saved.unlaunched_native_message(run);
    }
    // A previous ambiguous launch of this same input rules out automatic
    // retry, but a person can still resume the held queue a second time.
    saved.is_native_start()
        && saved.launched_turn.as_deref() == turn
        && saved.output_error().is_none()
        // Explicit queue resume still waits for retirement and repeats the
        // physical fence. A failed flush continues to prevent automatic retry.
        && saved.progress.as_ref().is_some_and(|progress| {
            progress.complete
                && progress.advanced_at.is_none()
                && progress.runner_id.is_some()
                && progress.runner_id.as_deref() == saved.runner_id()
                && progress.turn_id.as_deref() == turn
        })
}

pub(crate) fn resume_native_queue(db: &Db<'_>, run: &Value) -> Result<bool> {
    let saved = RunCheckpoint::load_in(db, text(run, "chatId"))?;
    if let Some(saved) = saved {
        return Ok(interrupted_native_start(run, &saved));
    }
    Ok(RunCheckpoint::frozen_before_native_placement(run)
        && run["sessionId"].is_null()
        && run["recoveryPending"] != true
        && matches!(
            RunStatus::of(run),
            Some(RunStatus::Failed | RunStatus::Cancelled)
        ))
}

/// Whether resuming the conversation should leave its stopped turn alone: the turn's
/// message went back to its author, or it is no longer waiting and a message written since
/// starts the next turn. A turn message held behind the pause is replayed first, as a
/// recovery, so the agent that may have it is told to check what it already did.
pub(crate) fn skips_replay(db: &Db<'_>, chat_id: &str, run: &Value) -> Result<bool> {
    let run_id = text(run, "chatId");
    // A stopped turn gives the session to its wakeup or the next unclaimed message.
    if let Some(chat) = db.conversation(chat_id)?
        && continuation::preserves_queue(db, &chat, run)?
    {
        return Ok(true);
    }
    if turn_returned(db, run_id)?
        || resume_native_queue(db, run)?
        || RunCheckpoint::antigravity_replay_refused_in(db, run)?
        || RunCheckpoint::native_replay_refused_in(db, run_id)?
        || RunCheckpoint::wait_launch_claimed_in(db, run)?
    {
        return Ok(true);
    }
    let turn = run["chatExecution"]["messageId"].as_str();
    let ended_at = turn_end(db, run)?;
    let written_since = db.conversation_messages(chat_id)?.iter().any(|message| {
        message.status == MessageStatus::Queued
            && message.question_id.is_none()
            && message.created_at > ended_at
            && Some(message.id.as_str()) != turn
    });
    Ok(written_since && !turn_held(db, chat_id, run)?)
}

/// The stopped turn still holds a message: its own, steering or an answer it claimed, even
/// after Stop was pressed, which the agent may have read, or a message from before it ended
/// held for a person. Resuming replays the turn first, as a recovery that tells the agent to
/// check what it did, and held messages follow it.
pub(crate) fn turn_held(db: &Db<'_>, chat_id: &str, run: &Value) -> Result<bool> {
    // The turn holds nothing to replay, including when a new message replaced its wakeup.
    if let Some(chat) = db.conversation(chat_id)?
        && continuation::preserves_queue(db, &chat, run)?
    {
        return Ok(false);
    }
    if RunCheckpoint::wait_launch_claimed_in(db, run)? {
        return Ok(false);
    }
    let turn = run["chatExecution"]["messageId"].as_str();
    let ended_at = turn_end(db, run)?;
    Ok(db.conversation_messages(chat_id)?.iter().any(|message| {
        message.status == MessageStatus::Sending
            || (message.status == MessageStatus::Queued
                && (Some(message.id.as_str()) == turn || message.created_at <= ended_at))
    }))
}

/// A turn whose agent never received its message: no attempt launched a process for this
/// turn, for example when admission or the controller refused it. Once any attempt launched
/// one, the agent may have it, whatever later attempts reported. Checkpoints saved before
/// turns were recorded only know whether the run ever launched.
pub(super) fn never_received(checkpoint: Option<&RunCheckpoint>, run: &Value) -> bool {
    let Some(checkpoint) = checkpoint else {
        return run["startedAt"].is_null();
    };
    // A launch without a chat message records an empty turn.
    let turn = run["chatExecution"]["messageId"]
        .as_str()
        .unwrap_or_default();
    match &checkpoint.launched_turn {
        Some(launched) => launched != turn,
        None => !checkpoint.launched(),
    }
}

pub(super) fn unsent(db: &Db<'_>, chat_id: &str, run: &Value) -> Result<Unsent> {
    let execution = &run["chatExecution"];
    // A compaction carries no message: a person's messages written meanwhile follow it,
    // while those of rules and agents wait for a person, as after any failure.
    let operation = !execution["operation"].is_null();
    let turn = execution["messageId"].as_str();
    let ended_at = turn_end(db, run)?;
    let mut unsent = Unsent::default();
    // Generated trial prompts stay with their delegated checkout on admission
    // failure. Returning one as a draft would make retry lose the common plan.
    let trial_message = crate::delegation::comparison::initial_message(db, chat_id)?;
    let checkpoint = RunCheckpoint::load_in(db, text(run, "chatId"))?;
    let replay_refused = checkpoint
        .as_ref()
        .is_some_and(|saved| saved.antigravity_replay_refused(turn));
    let native_uncertain = checkpoint
        .as_ref()
        .is_some_and(RunCheckpoint::native_replay_refused);
    let wait_uncertain = checkpoint
        .as_ref()
        .is_some_and(|saved| saved.wait_launch_claimed(run));
    let preserve_queued = checkpoint.as_ref().is_some_and(|saved| {
        wait_uncertain
            || saved.preparing_paused_native_input(run)
            || saved.native_resume_quota_required == Some(true)
            || (saved.native_steering_ready != Some(true)
                && native_uncertain
                && (saved.native_recovery_turn.is_some() || saved.native_history.is_some()))
    });
    let received = !never_received(checkpoint.as_ref(), run);
    for message in db.conversation_messages(chat_id)? {
        let pending = matches!(
            message.status,
            MessageStatus::Queued | MessageStatus::Sending
        );
        let own = !operation && Some(message.id.as_str()) == turn;
        // Steering or an answer the stopping turn claimed after Stop belongs to it too.
        if !pending
            || (message.created_at > ended_at && !own && message.status != MessageStatus::Sending)
        {
            continue;
        }
        if operation {
            if crate::conversation_writers::person(db, chat_id, &message.id)?.is_none() {
                unsent.held.push(message);
            }
            continue;
        }
        if preserve_queued && !own && message.status == MessageStatus::Queued {
            unsent.held.push(message);
            continue;
        }
        // The turn's own message, and steering being sent to it, reached the agent only if a
        // process launched for this turn.
        let uncertain = received && (own || message.status == MessageStatus::Sending);
        if (native_uncertain || wait_uncertain) && uncertain {
            // This input may have reached the provider. Keep it in the transcript,
            // but neither return it as undelivered nor queue it ahead of new input.
            unsent.cancelled.push(message);
            continue;
        }
        let author = if message.question_id.is_some()
            || (uncertain && !replay_refused)
            || trial_message.as_deref() == Some(message.id.as_str())
        {
            None
        } else {
            crate::conversation_writers::person(db, chat_id, &message.id)?
        };
        match author {
            Some(author) => unsent.returning.push((message, author)),
            None if replay_refused && (own || uncertain) => unsent.cancelled.push(message),
            None => unsent.held.push(message),
        }
    }
    Ok(unsent)
}

/// The tick settles a turn that did not succeed once: later ticks leave a person's
/// resumption alone. A run continues across turns; its end time names this one.
pub(super) fn settled_key(run: &Value) -> String {
    format!("turn-settled:{}", text(run, "chatId"))
}

pub(super) fn settled(db: &Db<'_>, run: &Value) -> Result<bool> {
    Ok(db
        .kv(&settled_key(run))?
        .is_some_and(|ended| ended == run["finishedAt"]))
}

/// Returns a person's unsent messages to them instead of replaying them, and holds the rest
/// behind a pause, queued again. The execution is read again here: a manual resume since the
/// tick read it keeps its message.
pub(crate) fn settle_turn(db: &Db<'_>, chat_id: &str, ended: &Value) -> Result<()> {
    let Some(run) = db.run(text(ended, "chatId"))? else {
        return Ok(());
    };
    if run["status"] != ended["status"]
        || run["finishedAt"] != ended["finishedAt"]
        || run["chatExecution"]["messageId"] != ended["chatExecution"]["messageId"]
        || settled(db, &run)?
    {
        return Ok(());
    }
    if let Some(chat) = db.conversation(chat_id)?
        && continuation::preserves_queue(db, &chat, &run)?
    {
        return Ok(());
    }
    db.set(&settled_key(&run), &run["finishedAt"], None)?;
    let turn = run["chatExecution"]["messageId"].as_str();
    let unsent = unsent(db, chat_id, &run)?;
    // A cancellation already paused the conversation when it was requested.
    let held = !unsent.held.is_empty();
    let ended_at = turn_end(db, &run)?;
    for mut message in unsent.held {
        // A message claimed after Stop stays claimed: the turn holds it, so resuming replays
        // the turn first and delivers it again.
        if message.status == MessageStatus::Sending && message.created_at <= ended_at {
            message.status = MessageStatus::Queued;
            db.save_message(&message)?;
        }
    }
    if held && !conversation(db, chat_id)?.paused {
        pause_in(db, chat_id, true)?;
    }
    for mut message in unsent.cancelled {
        cancel_uncertain_message(db, chat_id, &mut message)?;
    }
    for (mut message, author) in unsent.returning {
        // This turn cannot be replayed once its message went back to its author.
        if Some(message.id.as_str()) == turn {
            db.set(
                &format!("turn-returned:{}", text(&run, "chatId")),
                &message.id.clone().into(),
                None,
            )?;
        }
        db.set(&returned_key(&message.id), &author.into(), None)?;
        message.status = MessageStatus::Cancelled;
        db.save_message(&message)?;
    }
    Ok(())
}

pub(crate) fn returned_key(message: &str) -> String {
    format!("message-returned:{message}")
}

/// Whether a failure or stop returned this turn's message to its author: replaying the turn
/// would deliver a message that is back in their composer.
pub(crate) fn turn_returned(db: &Db<'_>, run: &str) -> Result<bool> {
    Ok(db.kv(&format!("turn-returned:{run}"))?.is_some())
}

/// Applies the provider, model, reasoning and speed chosen for this message. The speed is
/// independent of the model: it carries over model changes, not a change of coding agent.
pub(crate) fn select_agent(
    snapshot: &mut Value,
    run: Option<&Value>,
    message: &Value,
) -> Result<()> {
    let previous = run.map_or(
        &snapshot["snapshot"]["agent"],
        |run| &run["snapshot"]["agent"],
    );
    let implicit_provider = text(message, "provider").is_empty();
    let provider = if implicit_provider {
        Provider::of_agent(previous)?.as_str()
    } else {
        text(message, "provider")
    }
    .to_owned();
    crate::coding_agent::catalog::validate_change(previous, &provider, text(message, "model"))?;
    let inherited_model = text(previous, "model").to_owned();
    let inherited_reasoning = text(previous, "reasoning").to_owned();
    let inherited_speed = text(previous, "speed").to_owned();
    let continues = provider == Provider::of_agent(previous)?.as_str();
    let execution_backend = run.map(|run| {
        run["snapshot"]["agent"]["access"]["backend"]
            .as_str()
            .unwrap_or("firecracker")
            .to_owned()
    });

    let switched = provider != Provider::of_run(snapshot)?.as_str();
    let agent = &mut snapshot["snapshot"]["agent"];
    if agent["access"]["backend"] == "auto"
        && let Some(backend) = execution_backend
    {
        agent["access"]["backend"] = backend.into();
    }
    if continues || switched {
        // Naming the same engine still follows the conversation's selection.
        // Changed native/profile defaults are resolved atomically before launch.
        agent["model"] = if continues {
            inherited_model
        } else {
            String::new()
        }
        .into();
        agent["reasoning"] = if continues {
            inherited_reasoning
        } else {
            String::new()
        }
        .into();
        set_speed(agent, if continues { &inherited_speed } else { "" });
    }
    if !text(message, "model").is_empty() {
        agent["model"] = message["model"].clone();
        agent["reasoning"] = text(message, "reasoning").into();
    }
    if !text(message, "reasoning").is_empty() {
        agent["reasoning"] = message["reasoning"].clone();
    }
    if !text(message, "speed").is_empty() {
        set_speed(agent, text(message, "speed"));
    }
    // Another coding agent's run has no speed to keep, even one inherited from its profile.
    if provider != Provider::Codex.as_str() {
        set_speed(agent, "");
    }
    if provider == Provider::Acp.as_str()
        && let Some(agent) = agent.as_object_mut()
    {
        agent.remove("fallback");
    }
    agent["provider"] = provider.into();
    Ok(())
}

/// Snapshots without a speed run at Standard.
pub(super) fn set_speed(agent: &mut Value, speed: &str) {
    if !speed.is_empty() {
        agent["speed"] = speed.into();
    } else if let Some(agent) = agent.as_object_mut() {
        agent.remove("speed");
    }
}

/// Reuses the chat's run for the next turn, handing the transcript to a fresh
/// native session when the provider changed or a new session was requested.
pub(super) fn continue_run(
    db: &Db<'_>,
    chat: &Conversation,
    run: &Value,
    snapshot: &Value,
    mut execution: ChatExecution,
    wakeup_id: Option<&str>,
) -> Result<()> {
    let agent = &snapshot["snapshot"]["agent"];
    require_workspace_access(run, agent)?;
    let run_id = text(run, "chatId");
    let mut checkpoint = match RunCheckpoint::load_in(db, run_id)? {
        Some(value) => value,
        // A turn stopped or failed before it ever launched starts afresh.
        None if chat.cancelled_by_deletion
            || (run["status"] != RunStatus::Succeeded && run["startedAt"].is_null()) =>
        {
            RunCheckpoint::default()
        }
        None => return Err(Error::conflict("Run checkpoint not found")),
    };
    if checkpoint.antigravity_replay_refused(Some(&execution.message_id)) {
        return Err(Error::conflict(crate::antigravity::FRESH_INPUT_MESSAGE));
    }
    let same_input = run["chatExecution"]["messageId"] == execution.message_id;
    if same_input && checkpoint.wait_launch_claimed(run) {
        return Err(Error::conflict(
            crate::worker::checkpoint::WAIT_CONTINUATION_UNCERTAIN_MESSAGE,
        ));
    }
    if same_input && checkpoint.native_replay_refused() {
        return Err(Error::conflict(
            crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
        ));
    }
    // An unsent wait can change providers while waiting for an account.
    // Keep the receipt and dispatch checks bound to that same input.
    let staged_wait = run["waitInputId"]
        .as_str()
        .filter(|id| same_input && *id == execution.message_id);
    let wakeup_id = wakeup_id.or(staged_wait);
    let provider = Provider::of_run(snapshot)?;
    let expired = chat.environment_expired || run["environmentExpired"] == true;
    let fresh_environment_without_session =
        run["environmentExpiredAt"].is_number() && !run["sessionId"].is_string();
    // A turn that handed the conversation over failed before its session existed: the
    // next message hands it over again rather than starting without its history.
    let unfinished_handoff = run["status"] != RunStatus::Succeeded
        && run["chatExecution"]["context"].is_string()
        && !run["sessionId"].is_string();
    let new_input_without_antigravity_session = provider.uses_acp_receipts()
        && run["sessionId"].is_null()
        && run["chatExecution"]["messageId"]
            .as_str()
            .is_some_and(|previous| {
                previous != execution.message_id
                    && checkpoint.antigravity_replay_refused(Some(previous))
            });
    // A failed staging retry can clear the relay flag while the same
    // input still has an unresolved launch from an earlier attempt.
    let prior_claim = checkpoint.launched_turn.as_deref() == Some(execution.message_id.as_str());
    let uncertain_start =
        (checkpoint.launched() || prior_claim) && interrupted_native_start(run, &checkpoint);
    let restart_requested = expired
        || uncertain_start
        || fresh_environment_without_session
        || unfinished_handoff
        || new_input_without_antigravity_session;
    let keeps_session = provider == Provider::of_run(run)? && !restart_requested;
    if !keeps_session {
        if !expired && (run["sessionId"].is_string() || new_input_without_antigravity_session) {
            checkpoint.workspace_initialized = Some(true);
        }
        let history = handoff_context(db, run_id)?;
        execution.context = Some(if uncertain_start && history.is_empty() {
            "The previous attempt ended before delivery could be confirmed. Check the workspace and verify external effects before repeating any action.".into()
        } else {
            history
        });
        // A handoff can reuse the message ID, but the new provider cannot
        // resume the previous session or use its single-use authorization.
        checkpoint.paused_native_input = None;
        checkpoint.paused_native_turn = None;
        checkpoint.antigravity_manual_resume = None;
        checkpoint.launched = Some(false);
        // The same turn relaunched with another coding agent keeps its earlier launch: the
        // first agent may already have its message.
        if checkpoint.launched_turn.as_deref() != Some(execution.message_id.as_str()) {
            checkpoint.launched_turn = None;
        }
        db.change_run(
            run_id,
            crate::runs::RunChanges {
                session_id: Some(None),
                resume_available: Some(false),
                // The fresh session starts with an empty context.
                boundary: Some(json!({ "contextUsage": null })),
                ..Default::default()
            },
        )?;
        let status = if expired {
            "Starting a fresh environment using the preserved conversation history".to_owned()
        } else {
            format!(
                "Continuing with {} · conversation context and workspace preserved",
                provider.label()
            )
        };
        db.event(run_id, &EventKind::Status, &status, None)?;
    }
    // A due wake can adopt this run without passing through next_queued.
    // Close its possibly published steering before replacing its checkpoint.
    if run["status"] == RunStatus::Succeeded && checkpoint.native_replay_refused() {
        for mut message in db.conversation_messages(&chat.id)? {
            if message.status == MessageStatus::Sending {
                cancel_uncertain_message(db, &chat.id, &mut message)?;
            }
        }
    }
    checkpoint.completed = Some(false);
    checkpoint.output_interrupted = None;
    checkpoint.provider_failed = None;
    // Queue the cutoff with the input, before the held worker can lose its
    // environment to shutdown and leave a replacement to finish the turn.
    let retired_wake = checkpoint
        .retired_native_wake
        .take()
        .filter(|wake| Some(wake.id.as_str()) == wakeup_id)
        // Only a wait continues the environment it was scheduled in.
        .filter(|wake| !goals::owns(&wake.id));
    let native_continuation = keeps_session
        && run["status"] == RunStatus::Succeeded
        && run["sessionId"].is_string()
        && checkpoint.native_execution(run);
    let fresh_wake_budget = native_continuation
        && checkpoint.held_environment.is_none()
        && retired_wake
            .as_ref()
            .is_some_and(|wake| wake.deadline.is_none());
    let native_deadline = if native_continuation {
        checkpoint
            .held_environment
            .as_ref()
            .filter(|held| {
                checkpoint.runner_id() == Some(held.attempt.as_str())
                    && checkpoint.closing_held_generation.as_deref()
                        != Some(held.generation.as_str())
                    && now() < held.expires_at
            })
            .map(|held| held.expires_at)
            .or_else(|| {
                retired_wake.map(|wake| {
                    wake.deadline.unwrap_or_else(|| {
                        let at = now();
                        let limit = crate::run_limits::budget_ms(agent)
                            .map(|budget| at.saturating_add(budget));
                        crate::microvm::plan::execution_deadline(limit, at)
                    })
                })
            })
    } else {
        None
    };
    checkpoint.native_resume = native_deadline
        .map(|deadline| crate::worker::checkpoint::NativeResume::Preparing { deadline });
    checkpoint.native_resume_quota_required =
        (checkpoint.native_resume.is_some() && wakeup_id.is_some()).then_some(true);
    checkpoint.native_initial_turn = None;
    checkpoint.native_history = None;
    checkpoint.native_recovery_turn = None;
    checkpoint.native_steering_ready = None;
    checkpoint.antigravity_probe_retry = None;
    checkpoint.codex_quota = None;
    checkpoint.turn_pending = Some(true);
    checkpoint.recovery_deadline_ms = None;
    checkpoint.terminal_code = Some(None);
    checkpoint.controller_recoveries = None;
    checkpoint.controller_recovery_reservation = None;
    checkpoint.provider_failure_attempt = None;
    checkpoint.acknowledge_finalization_observation();
    checkpoint.provider_retry_reservation = None;
    checkpoint.pending_paid_admission = None;
    checkpoint.controller_observation = None;
    // A new turn after one that did not succeed gives up the environment that turn retained,
    // as a manual resume does. Recovery fences it before launch and reads
    // any terminal native job receipts still available on the old controller.
    if run["status"] != RunStatus::Succeeded
        && let Some(held) = checkpoint.held_environment.take()
        && checkpoint.runner_id() == Some(held.attempt.as_str())
        && !checkpoint.native_execution(run)
    {
        crate::worker::jobs::unknown(
            db,
            run_id,
            &held.attempt,
            "The previous environment will be stopped before continuing; background completion is unknown.",
        )?;
    }
    // An idle environment has no time limit to share. A message with one starts
    // elsewhere, and keeps its limit if the manager stops before that.
    if (checkpoint.held_environment.is_none()
        && (checkpoint.native_resume.is_none() || fresh_wake_budget))
        || crate::worker::idle::resting(db, run_id, &checkpoint)?
    {
        checkpoint.remaining_ms = Some(crate::run_limits::budget_ms(agent));
    }
    checkpoint.last_message = None;
    checkpoint.settled = None;
    checkpoint.retired_environment_deadline = None;
    checkpoint.retained_completion = None;
    checkpoint.store_in(db, run_id)?;
    if wakeup_id.is_none() && chat.wakeup.is_some() {
        db.save_wakeup(&chat.id, None)?;
    }
    let compaction = execution.operation.as_deref() == Some(COMPACT);
    // A provider switch can relaunch the frozen turn directly, without
    // selecting a live queue entry. Keep its original edit/withdrawal guard.
    let same_frozen_message =
        same_input && execution.recovery && wakeup_id.is_none() && !compaction;
    let recovery = execution.recovery;
    let mut patch = crate::runs::RunChanges {
        snapshot: Some(serde_json::from_value(snapshot["snapshot"].clone())?),
        status: Some(RunStatus::Queued),
        error: Some(None),
        retry: Some(None),
        finished_at: Some(None),
        cancel_requested_at: Some(None),
        recovery_pending: Some(checkpoint.held_environment.is_none()),
        boundary: Some(json!({
            "chatExecution": serde_json::to_value(execution)?,
            "waitInputId": wakeup_id,
            "chatMessageDigest": same_frozen_message.then_some(&run["chatMessageDigest"]),
            "chatMessageChanged": same_frozen_message.then_some(&run["chatMessageChanged"]),
            "environmentExpired": expired,
            "retiredWait": null,
            super::fallback::BOUNDARY: super::fallback::carried(db, &chat.id, run, agent)?,
            // The next turn's adapter announces again whether it can answer side questions.
            "sideQuestions": null,
            "sideQuestionsCompacting": null,
            "providerBackgroundTasks": null,
            "providerUnfinishedTools": null,
            "providerTurnTerminal": null,
            "sideQuestionsClosed": null,
        })),
        ..Default::default()
    };
    // A compaction answers no message: the last reply and its outcome stay current.
    if !compaction {
        patch.summary = Some(String::new());
        let boundary = patch.boundary.as_mut().unwrap();
        boundary["outcome"] = Value::Null;
        // A trial's latest turn may enter a new thread or finish without
        // metering. Only show a total reported for this turn.
        if run["snapshot"]["delegation"] == "comparison" {
            boundary["usage"] = Value::Null;
        }

        // Implicit completion retires questions asked before this turn (ADR-0099). A relaunch
        // of the same turn keeps its start (none for a first turn, so it retires nothing), and a
        // blocked report it loses still protects them.
        let blocked = run["outcome"]["status"] == "blocked";
        boundary["turnStartedAt"] = if recovery {
            run["turnStartedAt"].clone()
        } else {
            now().into()
        };
        boundary["earlierQuestionsKept"] =
            (recovery && (blocked || run["earlierQuestionsKept"] == true)).into();
    }
    db.change_run(run_id, patch)?;
    Ok(())
}

/// Starts the agent turn for `message` unless the chat or message changed meanwhile.
pub(super) fn launch_turn(
    db: &Db<'_>,
    chat_id: &str,
    run: Option<Value>,
    mut message: Value,
    mut snapshot: Value,
) -> Result<()> {
    let mut chat = conversation(db, chat_id)?;
    // Preparation can overlap a merge. Retry with the chat's current profile
    // rather than publishing a snapshot of the removed source.
    if chat.agent_id != snapshot["snapshot"]["agent"]["id"] {
        return Ok(());
    }
    // Retry preparation if a new turn, retirement or backend choice committed
    // while the snapshot was being built. The message stays queued.
    let current = db.run(&chat.id)?;
    let same_run = match (&run, &current) {
        (Some(expected), Some(current)) => same_turn(expected, current),
        (None, None) => true,
        _ => false,
    };
    if !same_run {
        return Ok(());
    }
    if crate::delegation::comparison::trial(db, chat_id)? {
        crate::delegation::comparison::restrict(&mut snapshot);
    } else if chat.requested_by.is_some() && crate::delegation::comparison::selected(db, chat_id)? {
        // Preserve the tree for scheduling, but the idle parent expects no report.
        snapshot["snapshot"]["delegation"] = "selected".into();
    }
    let waking = message["wakeup"].is_object();
    if !waking
        && let Some(run) = &current
        && (continuation::retirement_blocks_wait(db, &chat, run)?
            || continuation::holds_queue(db, &chat, Some(run))?)
    {
        return Ok(());
    }
    let unchanged = if waking {
        continuation::ready(db, &chat, current.as_ref(), now())?
            && serde_json::to_value(&chat.wakeup)? == message["wakeup"]
            && (!message["wakeup"]["condition"].is_object()
                || current.as_ref().is_some_and(|run| {
                    continuation::effective_observation(db, &chat, run, now())
                        .is_ok_and(|observation| observation.as_ref() == message.get("observation"))
                }))
    } else {
        find_message(db, chat_id, text(&message, "id"))?.is_some_and(|current| {
            current.status == MessageStatus::Queued
                && serde_json::from_value::<Message>(message.clone())
                    .is_ok_and(|message| same_content(&current, &message))
        })
    };
    let held_by_pause = chat.paused
        && (!message["questionId"].is_string()
            || held_answers(db, chat_id, chat.paused)?.contains(text(&message, "id")));
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active
        || held_by_pause
        || !unchanged
    {
        return Ok(());
    }
    if let Some(run) = &current {
        let run_id = text(run, "chatId");
        // The expiry owner settles the last turn before a follow-up can use
        // this conversation again. Its poll may be behind the scheduler.
        if crate::environment_expiration::pending(db, run_id)?
            || RunCheckpoint::awaiting_native_retirement_in(db, run_id)?
            || (!waking
                && RunStatus::of(run).is_some_and(RunStatus::is_resumable)
                && RunCheckpoint::hold_for_failed_native_cleanup_in(db, run_id)?)
            || (run["status"] == RunStatus::Succeeded
                && RunCheckpoint::held_deadline_elapsed_in(db, run_id, now())?)
        {
            return Ok(());
        }
    }
    let resumes_takeover = match current.as_ref().filter(|_| waking) {
        Some(run) => continuation::taken_over(db, &chat, run)?,
        None => false,
    };
    let observed_wakeup = if waking {
        let mut wakeup = serde_json::from_value(message["wakeup"].clone())?;
        if let Some(run) = &current {
            wait_for::revalidate_wait_observations(db, run, &mut wakeup);
            wait_for::record_resumed_display_sources(db, run, &wakeup)?;
        }
        let mut wakeup = serde_json::to_value(wakeup)?;
        if message["observation"].is_object() {
            wakeup["observation"] = message["observation"].clone();
        }
        Some(wakeup)
    } else {
        None
    };
    crate::coding_agent_configuration::freeze_message(db, &mut snapshot, run.as_ref(), &message)?;
    let provider = Provider::of_run(&snapshot)?;
    provider
        .adapter()
        .validate_agent(&snapshot["snapshot"]["agent"])?;
    let message_id = text(&message, "id");
    let input = text(&message, "text");
    let first_input = match &run {
        None => true,
        Some(previous) if previous["chatExecution"]["messageId"] == message_id => {
            resume_native_queue(db, previous)?
        }
        _ => false,
    };
    let scheduled_brief = first_input
        && crate::rules::engine::conversations::origin_rule_for_chat(db, chat_id)?
            .is_some_and(|origin| origin.schedule)
        && crate::conversation_writers::person(db, chat_id, message_id)?.is_none();
    // A scheduled brief is text for the model. A leading slash otherwise
    // becomes an engine command when it is the first input in Claude Code.
    let input = if scheduled_brief {
        format!("Task brief:\n{input}")
    } else {
        input.to_owned()
    };
    // An isolated workspace retains its mounted skills across turns, even
    // when an initialized Firecracker disk resumes without a live runner.
    if run.is_some()
        && let Some(checkpoint) = RunCheckpoint::load_in(db, chat_id)?
        && let Some(prepared) = checkpoint.prepared()
        && prepared["isolated"] == true
    {
        crate::skills::retain_matching(&mut snapshot["snapshot"]["skills"], &prepared["skills"]);
    }
    let mut model_input = with_invoked_skills(&input, &snapshot["snapshot"]["skills"]);
    // A person's follow-up replaced the agent's own wait: the next input names it.
    if !waking
        && let Some(previous) = &current
        && let Some(wakeup) = &chat.wakeup
        && !goals::owns(&wakeup.id)
        && continuation::person_replaces_wait(db, &chat, previous)?
    {
        model_input.push_str("\n\n");
        model_input.push_str(&continuation::superseded_wait_note(&wakeup.reason));
    }
    if !waking
        && message["plan"] != true
        && let Some(note) = goals::reminder(db, chat_id, message_id)?
    {
        model_input.push_str("\n\n");
        model_input.push_str(&note);
        goals::pursue(db, chat_id, message_id)?;
    }
    let execution = ChatExecution {
        message_id: message_id.to_owned(),
        text: model_input,
        attachments: serde_json::from_value(message["attachments"].clone())?,
        recovery: false,
        context: None,
        plan: message["plan"] == true,
        after_plan: run.as_ref().is_some_and(follows_plan),
        operation: None,
        previous: None,
    };
    // A wakeup resumes a turn; only a message launches one. Both record what they freeze.
    let launched_by = (!waking).then(|| execution.message_id.clone());
    let previous_turn = run.as_ref().map(|run| {
        json!({
            "status": run["status"],
            "error": run["error"],
        })
    });
    let run_id = if let Some(run) = run {
        continue_run(
            db,
            &chat,
            &run,
            &snapshot,
            execution,
            message["wakeup"]["id"].as_str(),
        )?;
        text(&run, "chatId").to_owned()
    } else {
        crate::native::policy::apply(&mut snapshot, &serde_json::to_value(&chat)?);
        // A fork already has delivered history, but no execution or native checkpoint.
        let mut execution = execution;
        let history = handoff_context(db, chat_id)?;
        if !history.is_empty() {
            execution.context = Some(history);
        }
        snapshot["chatExecution"] = serde_json::to_value(execution)?;
        if let Some(seed) = db.kv(&crate::delegation::snapshot::key(&chat.id))? {
            snapshot["delegatedProject"] = json!({ "project": seed["project"] });
        }
        crate::runs::admit_prepared(db, &snapshot)?;
        chat.id.clone()
    };
    db.delete(&format!("turn-returned:{run_id}"))?;
    db.delete(&format!("turn-settled:{run_id}"))?;
    if chat.paused {
        // A fresh answer may start a new turn through a paused queue. Stop
        // still holds older answers, but no longer describes this attempt.
        crate::delegation::comparison::mark_stop(db, chat_id, false)?;
    }
    match &launched_by {
        Some(message) => {
            crate::conversation_writers::record_turn(db, &run_id, message)?;
            // The chosen turn can change providers and lose its previous
            // session. Freeze the live input before any admission attempt.
            if provider.uses_acp_receipts()
                || crate::native::policy::supports(&snapshot["snapshot"]["agent"], "native")
            {
                let input = required(find_message(db, chat_id, message)?, "Message not found")?;
                let digest = crate::conversation_writers::entry_digest(&input)?;
                db.change_run(
                    &run_id,
                    crate::runs::RunChanges {
                        boundary: Some(json!({ "chatMessageDigest": digest })),
                        ..Default::default()
                    },
                )?;
            }
        }
        None => crate::conversation_writers::record_relaunch(db, &run_id, &chat.id)?,
    }
    crate::rules::engine::conversations::begin_chat_turn(
        db,
        &chat.id,
        &run_id,
        launched_by.as_deref(),
        previous_turn.as_ref(),
    )?;
    chat.cancelled_by_deletion = false;
    chat.environment_expired = false;
    chat.wakeup = None;
    db.save_conversation(&chat)?;
    // Keep an accepted resume until admission so retirement can retain its
    // wait. An ordinary Stop or a different turn still clears it.
    if !resumes_takeover {
        continuation::clear_takeover(db, &chat.id)?;
    }
    db.delete(&format!("chat-error:{}", chat.id))?;
    if let Some(observed_wakeup) = observed_wakeup {
        let continues_goal = goals::owns(text(&message["wakeup"], "id"));
        if continues_goal {
            goals::count_turn(db, &chat.id)?;
        }
        db.event(
            &chat.id,
            &EventKind::ChatWakeup,
            if continues_goal {
                "Continuing toward the goal"
            } else {
                "Resuming after scheduled wait"
            },
            Some(&observed_wakeup),
        )?;
        if resumes_takeover {
            tracing::info!(
                chat_id = %chat.id,
                run_id = %run_id,
                wakeup_id = text(&message["wakeup"], "id"),
                "Resuming a wait after stopping the turn that blocked it"
            );
        }
        return Ok(());
    }
    message["status"] = MessageStatus::Sending.into();
    db.put_message(&message)?;
    Ok(())
}
