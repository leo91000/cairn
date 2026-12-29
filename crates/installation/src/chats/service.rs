use super::*;

impl Service {
    pub async fn chat_list(&self) -> Result<Vec<Value>> {
        self.store.read(|db| list(db)).await
    }

    pub async fn chat_detail(&self, id: &str) -> Result<Value> {
        let id = id.to_owned();
        self.store.read(move |db| detail(db, &id)).await
    }

    pub async fn chat_create(&self, input: Value) -> Result<Value> {
        let origin = crate::native::policy::origin();
        if origin.known() {
            crate::native::policy::refresh_agent(
                self,
                input["agentId"]
                    .as_str()
                    .unwrap_or(crate::config::MAIN_AGENT_ID),
            )
            .await?;
        }
        self.store
            .transaction(move |db| create_as(db, input, &origin))
            .await
    }

    pub async fn chat_send(&self, id: &str, input: Value) -> Result<Value> {
        let values = parse_message(input)?;
        let origin = crate::native::policy::origin();
        if origin.known() {
            crate::native::policy::refresh_chat(self, id).await?;
        }
        let id = id.to_owned();
        let result = self
            .store
            .transaction(move |db| send(db, &id, values, None, &origin))
            .await?;
        self.worker.notify();
        Ok(result)
    }

    pub async fn chat_edit(&self, id: &str, message: &str, input: Option<Value>) -> Result<Value> {
        let origin = crate::native::policy::origin();
        if origin.known() {
            crate::native::policy::refresh_chat(self, id).await?;
        }
        let (id, message) = (id.to_owned(), message.to_owned());
        let values = input
            .map(|mut input| {
                input["id"] = message.clone().into();
                parse_edit(input)
            })
            .transpose()?;
        let result = self
            .store
            .transaction(move |db| edit_as(db, &id, &message, values, &origin))
            .await?;
        self.worker.notify();
        Ok(result)
    }

    /// Compacts the conversation's native context while it is idle.
    pub(crate) async fn chat_compact_live(
        &self,
        id: &str,
        authorize: crate::authorization::Authorization,
    ) -> Result<Value> {
        authorize.recheck().await?;
        let origin = crate::native::policy::origin();
        if origin.known() {
            crate::native::policy::refresh_chat(self, id).await?;
        }
        let id = id.to_owned();

        // Compaction starts its own environment, so an idle one is not a reason to refuse it.
        self.worker.release_idle(&id).await;
        // A succeeded execution's worker may still be saving its checkpoint: the compaction resets
        // it, so it waits for that worker to release the conversation, like resuming does.
        let active = self.worker.active.lock().await;
        authorize.recheck().await?;
        if active.contains_key(&id) {
            return Err(Error::conflict(
                "Wait for the current turn to finish before compacting.",
            ));
        }
        authorize.recheck().await?;
        let result = self
            .store
            .transaction(move |db| {
                authorize.authorize(db)?;
                compact(db, &id, &origin)
            })
            .await?;
        drop(active);
        self.worker.notify();
        Ok(result)
    }

    pub async fn chat_pause(&self, id: &str, paused: bool) -> Result<Value> {
        let id = id.to_owned();
        let result = self
            .store
            .transaction(move |db| pause_in(db, &id, paused))
            .await?;
        self.worker.notify();
        Ok(result)
    }

    pub async fn chat_acknowledge(&self, run_id: &str, message_id: &str) -> Result<()> {
        let (run_id, message_id) = (run_id.to_owned(), message_id.to_owned());
        self.store
            .transaction(move |db| acknowledge(db, &run_id, &message_id))
            .await
    }

    pub async fn chat_tick(&self, active: &HashSet<String>) -> Result<()> {
        self.expire_attachment_uploads().await?;
        followups::dispatch(self).await?;
        let expiring = crate::environment_expiration::pending_runs(self).await?;
        let (chats, side_open) = self
            .store
            .read_snapshot(|db| {
                let side_open = side_questions::open_chats(db)?;
                Ok((db.chat_tick_candidates(&side_open)?, side_open))
            })
            .await?;

        self.skill_repositories.prune().await;
        continuation::prune_wait_checks(&self.wait_checks, &chats);
        for chat in chats {
            // Before anything holds the conversation (deletion, cleaning, a pending agent
            // switch): a stopped turn's side questions fail now.
            if side_open.contains(&chat.id) {
                let chat_id = chat.id.clone();
                let expiring = self
                    .store
                    .read(move |db| side_questions::expiring(db, &chat_id))
                    .await?;
                if expiring {
                    let chat_id = chat.id.clone();
                    self.store
                        .transaction(move |db| side_questions::expire(db, &chat_id))
                        .await?;
                }
            }
            if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active
                || expiring.contains(&chat.id)
            {
                continue;
            }
            if self
                .store
                .read({
                    let id = chat.id.clone();
                    move |db| db.engine_switch(&id)
                })
                .await?
                .is_some_and(|value| value.pending)
            {
                continue;
            }
            let run = self
                .store
                .read({
                    let id = chat.id.clone();
                    move |db| db.run(&id)
                })
                .await?;
            if let Some(run) = run.as_ref().filter(|run| run_is_active(run)) {
                // Messages sent while compacting wait for the next turn instead of steering.
                // A queued execution has no process to read steering yet: it is claimed once one
                // runs, so a turn that never ran gives it back with its message.
                if !is_compaction(run) && run["status"] != RunStatus::Queued {
                    self.publish_steering(&chat, run, side_open.contains(&chat.id))
                        .await?;
                }
                // An announcement is advisory: it never holds up other conversations.
                if chat.wakeup.is_some()
                    && let Err(error) = self.chat_announce_blocked_wait(&chat, run).await
                {
                    tracing::warn!(chat_id = %chat.id, error = %error, "Blocked wait announcement unavailable");
                }
                continue;
            }
            let busy = run.as_ref().is_some_and(|run| {
                active.contains(text(run, "chatId")) || run["recoveryPending"] == true
            });
            if busy {
                continue;
            }
            // The provider-active snapshot may predate the final handoff from
            // a held worker. It still owns admission until housekeeping ends.
            if self.worker.has_native_cleanup_handoff(&chat.id).await {
                continue;
            }
            let id = chat.id.clone();
            if chat.wakeup.is_some()
                && let Some(previous) = run.as_ref().filter(|run| run["environmentExpired"] == true)
            {
                let (waiting, previous) = (chat.clone(), previous.clone());
                if self
                    .store
                    .read(move |db| continuation::retirement_blocks_wait(db, &waiting, &previous))
                    .await?
                {
                    continue;
                }
            }
            // Stopping a turn to resume its wait preserves the unclaimed queue.
            let ended = run
                .as_ref()
                .filter(|run| needs_attention(&chat, Some(run)))
                .cloned();
            let keeps_queue = match ended {
                Some(ended) => {
                    let chat = chat.clone();
                    self.store
                        .read(move |db| continuation::preserves_queue(db, &chat, &ended))
                        .await?
                }
                None => false,
            };
            if let Some(run) = run
                .as_ref()
                .filter(|run| !keeps_queue && needs_attention(&chat, Some(run)))
            {
                self.chat_cancel_wait(&id).await?;
                // Read first: an idle failed conversation needs no writer on each tick.
                let (chat_id, ended) = (id.clone(), run.clone());
                let settling = self
                    .store
                    .read(move |db| Ok(db.has_pending_messages(&chat_id)? && !settled(db, &ended)?))
                    .await?;
                if settling {
                    // The next tick dispatches what remains, unless a pause holds it.
                    let (chat_id, ended) = (id.clone(), run.clone());
                    self.store
                        .transaction(move |db| settle_turn(db, &chat_id, &ended))
                        .await?;
                    // No turn runs now: steering returned to its author must not wait in the
                    // inbox for the next turn's process.
                    let directory = self
                        .config
                        .data_dir
                        .join("runs")
                        .join(text(run, "chatId"))
                        .join("chat-input");
                    if tokio::fs::try_exists(&directory).await.unwrap_or(false) {
                        side_questions::publish_inbox(
                            &self.store,
                            text(run, "chatId"),
                            "",
                            &directory,
                            Vec::new(),
                            None,
                        )
                        .await?;
                    }
                    continue;
                }
                if chat.paused {
                    continue;
                }
            }
            if self
                .store
                .read({
                    let chat_id = chat.id.clone();
                    move |db| RunCheckpoint::awaiting_native_retirement_in(db, &chat_id)
                })
                .await?
            {
                continue;
            }
            // A scheduled wait continues the current task before queued follow-ups.
            let (waiting_chat, waiting_run) = (chat.clone(), run.clone());
            let waiting = self
                .store
                .read(move |db| continuation::holds_queue(db, &waiting_chat, waiting_run.as_ref()))
                .await?;
            let chat_id = id.clone();
            let message = if waiting {
                None
            } else {
                self.store
                    .transaction(move |db| next_queued(db, &chat_id))
                    .await?
            };
            let message = match message {
                Some(message) => message,
                None => {
                    if chat.paused {
                        continue;
                    }
                    // Whatever held the goal when its last turn ended (a question, a pause, a
                    // withdrawn message) is over: the next tick starts its continuation.
                    if chat.wakeup.is_none() {
                        let chat_id = id.clone();
                        if self
                            .store
                            .read(move |db| goals::continues(db, &chat_id))
                            .await?
                        {
                            let chat_id = id.clone();
                            self.store
                                .transaction(move |db| goals::advance(db, &chat_id))
                                .await?;
                            self.worker.notify();
                        }
                        continue;
                    }
                    let chat = chat.clone();
                    let run = run.clone();
                    let Some(message) = self
                        .store
                        .read(move |db| continuation::message(db, &chat, run.as_ref(), now()))
                        .await?
                    else {
                        continue;
                    };
                    message
                }
            };
            if let Some(wakeup) = message["wakeup"]["id"].as_str()
                && github::verify_wait_member(self, &chat.id, wakeup)
                    .await
                    .is_err()
            {
                continue;
            }
            if let Err(error) = self.chat_prepare(chat.clone(), run, message).await {
                self.store
                    .transaction(move |db| preparation_failed(db, &chat, error))
                    .await?;
            }
        }
        Ok(())
    }

    /// Writes steering messages where the running agent turn reads them.
    /// `side_open`: the conversation has side questions its reply may still receive.
    pub(super) async fn publish_steering(
        &self,
        chat: &Conversation,
        run: &Value,
        side_open: bool,
    ) -> Result<()> {
        let chat_id = chat.id.clone();
        let paused = chat.paused;
        let selecting = run.clone();
        let selection_chat = chat_id.clone();
        // Only a reply that announced side questions, with some to receive, reads them.
        let announced = side_open && run["sideQuestions"] == true;
        let Some((mut candidates, message_count, side_turn, quiet)) = self
            .store
            .read(move |db| {
                let Some(current) = steering_run(db, &selecting)? else {
                    return Ok(None);
                };
                let quiet = !paused
                    && !side_open
                    && current["status"] == RunStatus::Running
                    && !db.has_pending_messages(&selection_chat)?;
                let mut candidates = if quiet {
                    Vec::new()
                } else {
                    steering_candidates(db, &selection_chat, paused, &current)?
                };
                let message_count = candidates.len();
                let mut side_turn = String::new();
                if announced {
                    candidates.extend(side_questions::deliveries(db, &selection_chat, &current)?);
                    side_turn = text(&current["chatExecution"], "messageId").to_owned();
                }
                Ok(Some((candidates, message_count, side_turn, quiet)))
            })
            .await?
        else {
            return Ok(());
        };

        // Choose the final prefix before claiming it in the database. Messages
        // omitted from this write stay queued unless an earlier write claimed them.
        let mut steering = Vec::new();
        let mut encoded_bytes = 2;
        for (index, candidate) in candidates.iter().enumerate() {
            let mut message = candidate.clone();
            if index < message_count
                && let Some(turn) = run["chatExecution"]["messageId"].as_str()
            {
                message["inboxTurn"] = turn.into();
            }
            encoded_bytes += serde_json::to_vec(&message)?.len() + usize::from(index != 0);
            if encoded_bytes > crate::chat_inbox::ADAPTER_LIMIT {
                break;
            }
            if index < message_count {
                self.prepare_chat_files(text(run, "chatId"), &message["attachments"])
                    .await?;
            }
            steering.push(message);
        }
        candidates.truncate(message_count.min(steering.len()));
        let directory = self
            .config
            .data_dir
            .join("runs")
            .join(&chat.id)
            .join("chat-input");
        // No claim or replacement is needed. A concurrent arrival stays
        // pending for the next tick, and we never overwrite a newer publication.
        if quiet && side_questions::inbox_already_empty(&directory).await? {
            return Ok(());
        }

        // Nor may this write restore side questions an attempt removed meanwhile, or hand
        // one turn's side questions to the next.
        side_questions::publish_inbox(
            &self.store,
            text(run, "chatId"),
            &side_turn,
            &directory,
            steering,
            Some(side_questions::SteeringClaim {
                run: run.clone(),
                chat_id,
                candidates,
            }),
        )
        .await
    }

    pub(super) async fn chat_prepare(
        &self,
        chat: Conversation,
        run: Option<Value>,
        message: Value,
    ) -> Result<()> {
        let prompt = if message["questionId"].is_string() {
            // The structured response is carried by chatExecution, not by a
            // task prompt constrained to the ordinary composer budget.
            "Continue from the questionnaire response."
        } else if text(&message, "text").is_empty() {
            "Review the attached files."
        } else {
            text(&message, "text")
        };
        let task = json!({
            "id": chat.id,
            "name": chat.title,
            "prompt": prompt,
            "agentId": chat.agent_id,
            "projectId": chat.project_id,
        });
        let request = format!("{}/{}", chat.id, text(&message, "id"));
        let result = self.turn_snapshot(task, Some(&request), run.as_ref()).await;
        if matches!(result, Ok(None)) {
            return Ok(());
        }
        self.skill_repositories.finish(&request).await;
        let (mut snapshot, proofs) = result?.expect("pending refresh returned above");
        snapshot["snapshot"]["delegation"] = crate::delegation::role(
            &serde_json::to_value(&chat)?,
            &snapshot["snapshot"]["agent"],
        );
        select_agent(&mut snapshot, run.as_ref(), &message)?;
        let provider = Provider::of_run(&snapshot)?;
        provider
            .adapter()
            .validate_agent(&snapshot["snapshot"]["agent"])?;
        if message["plan"] == true {
            require_plan_turns(provider)?;
        }
        let chat_id = chat.id.clone();
        let _receipt = if message["wakeup"].is_object()
            && let Some(run) = &run
            && chat
                .wakeup
                .as_ref()
                .is_some_and(crate::waits::waits_for_job)
        {
            Some(self.worker.lock_job_receipts(text(run, "chatId")).await.0)
        } else {
            None
        };
        self.store
            .transaction(move |db| {
                for proof in proofs {
                    proof.authorize(db)?;
                }
                launch_turn(db, &chat_id, run, message, snapshot)
            })
            .await
    }
}
