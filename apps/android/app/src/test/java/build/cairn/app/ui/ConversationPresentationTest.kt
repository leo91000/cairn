package build.cairn.app.ui

import build.cairn.app.data.*
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class ConversationPresentationTest {
    @Test
    fun diskWaitFollowsAdmissionAcrossRetries() {
        val wait = build.cairn.contracts.DiskWait(false, "Titan", "2.15")
        val run = execution("queued", null).copy(diskWait = wait)
        assertEquals(
            "Vérification du disque…",
            chatWaitNotice(run.copy(diskWait = wait.copy(checking = true)))?.message,
        )
        for (status in listOf("queued", "running", "queued")) {
            val current = run.copy(status = status)
            assertEquals("En attente d’espace disque", chatWaitNotice(current)?.message)
            assertFalse(
                conversationState(Chat(id = "chat", execution = current), "Agent", null).working
            )
        }
        assertNull(chatWaitNotice(run.copy(status = "running", diskWait = null)))
        assertNull(chatWaitNotice(run.copy(status = "failed")))
        assertTrue(
            chatWaitNotice(run.copy(cancelRequestedAt = 1))!!.message.startsWith("Arrêt demandé")
        )
    }

    @Test
    fun `completion is implicit so only a succeeded turn needing attention shows its outcome`() {
        val blocked = TaskOutcome(status = "blocked", reason = "Vérifier la CI")
        assertNull(visibleOutcome(null))
        assertNull(visibleOutcome(execution("succeeded", null)))
        assertNull(visibleOutcome(execution("succeeded", TaskOutcome(status = "completed"))))
        // Like web, a failed or interrupted turn shows its failure rather than a stale report.
        assertNull(visibleOutcome(execution("failed", blocked)))
        assertSame(blocked, visibleOutcome(execution("succeeded", blocked)))
        assertEquals("Tâche bloquée", outcomeLabel(blocked))
    }

    private fun execution(status: String, outcome: TaskOutcome?) =
        ConversationExecution(
            chatId = "chat",
            status = status,
            outcome = outcome,
            snapshot =
                Snapshot(
                    agent =
                        Agent(
                            exclusiveNodes = emptyList(),
                            plugins = emptyList(),
                            id = "00000000-0000-4000-8000-000000000000",
                            name = "",
                            revision = "",
                            createdAt = 0,
                            access =
                                AccessPolicy(
                                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                                    projects = null,
                                    skills = null,
                                    mcps = null,
                                ),
                            provider = "codex",
                        ),
                    task =
                        build.cairn.contracts.ConversationTaskSnapshot(
                            id = "00000000-0000-4000-8000-000000000003"
                        ),
                ),
        )

    @Test
    fun `later admission waits do not borrow a recovered quota message or reset`() {
        val old = "You've hit your individual spend limit · resets Monday 3pm (UTC)"
        // The server marks a usage-limit failure current until its turn or execution moves on.
        val failed = listOf(failureCard(1, old, quota = true))
        val recovered = listOf(failureCard(1, old, quota = true, current = false))
        val admission =
            ConversationExecution(
                chatId = "chat",
                status = "queued",
                accountWaitReason = "Waiting for a Codex account with available usage.",
                snapshot =
                    Snapshot(
                        agent =
                            Agent(
                                exclusiveNodes = emptyList(),
                                plugins = emptyList(),
                                id = "00000000-0000-4000-8000-000000000000",
                                name = "",
                                revision = "",
                                createdAt = 0,
                                access =
                                    AccessPolicy(
                                        mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                                        projects = null,
                                        skills = null,
                                        mcps = null,
                                    ),
                                provider = "codex",
                            ),
                        task =
                            build.cairn.contracts.ConversationTaskSnapshot(
                                id = "00000000-0000-4000-8000-000000000003"
                            ),
                    ),
            )
        val quota = chatQuota(admission, recovered)!!
        assertEquals("Codex", quota.provider)
        assertEquals("", quota.message)
        assertFalse(quota.spend)
        assertNull(quota.reset)
        assertTrue(quota.automatic)
        assertEquals("", chatQuota(admission, failed)!!.message)

        val waiting = admission.copy(status = "running", accountWaitReason = "Usage exhausted.")
        assertEquals("", chatQuota(waiting, recovered)!!.message)
        val current = "You've hit your usage limit · resets Tuesday 9am (UTC)"
        val interrupted = recovered + failureCard(5, current, quota = true)
        assertEquals(current, chatQuota(waiting, interrupted)!!.message)
        assertEquals("Tuesday 9am (UTC)", chatQuota(waiting, interrupted)!!.reset)
        assertEquals(
            current,
            chatQuota(waiting.copy(status = "failed", error = current), failed)!!.message,
        )
    }

    @Test
    fun `quota waits stop the working label and saved failures require manual resume`() {
        val message = "You've hit your individual spend limit · your weekly limit resets 3pm (UTC)"
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "running",
                accountWaitReason =
                    "Usage exhausted. Waiting for an available Claude Code account to resume.",
            )
        val chat = Chat(id = "chat", execution = execution)
        assertEquals(
            ConversationState("En attente de quota", working = false),
            conversationState(chat, "Agent", null),
        )
        assertTrue(chatQuota(execution, emptyList())!!.automatic)
        val paused = chat.copy(paused = true)
        assertEquals("En pause", conversationState(paused, "Agent", null).status)
        assertTrue(chatQuota(paused.execution, emptyList())!!.automatic)
        val saved = chatQuota(execution.copy(status = "failed", error = message), emptyList())!!
        assertFalse(saved.automatic)
        assertEquals("3pm (UTC)", saved.reset)
        assertTrue(saved.spend)
        assertNull(
            chatQuota(
                execution.copy(status = "failed", error = "Authentication failed"),
                emptyList(),
            )
        )
        assertNull(
            chatQuota(execution.copy(status = "succeeded", accountWaitReason = null), emptyList())
        )
    }

    @Test
    fun `Antigravity 429 refusals have their own recovery title`() {
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "failed",
                provider = "antigravity",
                error =
                    "Antigravity refused the request (429). Try again or choose another coding agent.",
            )
        val refusal = chatQuota(execution, emptyList())!!
        assertEquals("Antigravity a refusé la requête (429)", refusal.refusalTitle)
        assertFalse(refusal.automatic)
        assertFalse(refusal.canResumeRefusal)
        assertNull(refusal.reset)
        assertNull(chatQuota(execution.copy(provider = "codex"), emptyList()))
        assertTrue(
            chatQuota(execution.copy(resumeAvailable = true), emptyList())!!.canResumeRefusal
        )
        val status = conversationState(Chat(id = "chat", execution = execution), "Agent", null)
        assertEquals("Échec", status.status)
        assertTrue(status.failed)
    }

    @Test
    fun `Antigravity quota after a steer requires a new message`() {
        val followUp = "Usage limit reached for Antigravity. Send a new message to continue."
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "failed",
                provider = "antigravity",
                error = followUp,
            )
        val quota = chatQuota(execution, listOf(failureCard(1, followUp, quota = true)))!!
        assertEquals("Antigravity", quota.provider)
        assertTrue(quota.requiresFollowUp)
        assertFalse(quota.automatic)
        assertEquals(
            ConversationState("Échec", working = false, failed = true),
            conversationState(Chat(id = "chat", execution = execution), "Agent", null),
        )
    }

    @Test
    fun `a failed run's banner is hidden once its reason shows as a failure notice`() {
        val capacity = "Selected model is at capacity. Please try a different model."
        val failure = failureCard(1, capacity)
        val chat =
            Chat(
                id = "chat",
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = "failed",
                        error = capacity,
                    ),
            )
        assertTrue(failureShown(chat, listOf(failure)))
        assertFalse(failureShown(chat, emptyList()))
        assertFalse(failureShown(chat, listOf(failure.copy(chatId = "other"))))
        assertFalse(failureShown(chat.copy(error = "Preparation failed"), listOf(failure)))
        assertFalse(
            failureShown(
                chat.copy(execution = chat.execution!!.copy(status = "queued")),
                listOf(failure),
            )
        )
        // The server keeps an adapter's stop echo and usage-limit bookkeeping out of the
        // conversation: such a card cannot stand for the reason.
        val stop = "Claude execution stopped."
        val echo = failureCard(1, stop, prominent = false)
        assertFalse(
            failureShown(chat.copy(execution = chat.execution!!.copy(error = stop)), listOf(echo))
        )
        // An execution records at most 10,000 characters of its error.
        val truncated = chat.copy(execution = chat.execution!!.copy(error = capacity.take(20)))
        assertTrue(failureShown(truncated, listOf(failure)))
    }

    private fun failureCard(
        id: Long,
        message: String,
        quota: Boolean = false,
        current: Boolean = true,
        prominent: Boolean = !quota,
    ) =
        TimelineCard(
            attempt = 0,
            content =
                build.cairn.contracts.TimelineContent.C(
                    TimelineNotice(
                        code = "failure",
                        detail = message,
                        origin = "turn",
                        prominent = prominent,
                        quota =
                            if (quota)
                                build.cairn.contracts.QuotaFailure(
                                    current = current,
                                    message = message,
                                    resetsAt = null,
                                )
                            else null,
                        state = "error",
                    )
                ),
            chatId = "chat",
            createdAt = id,
            id = "notice:$id",
            position = id,
            revision = id,
            source = id,
            turn = 1,
            updatedAt = id,
        )

    private val first = ChatMessage(id = "one", text = "Bonjour")
    private val second = ChatMessage(id = "two", text = "Ensuite")

    private val retryRun =
        ConversationExecution(
            chatId = "retry",
            status = "queued",
            accountWaitReason = "Temporary agent error. Retrying in 30 seconds (attempt 1/5).",
            retry =
                RunRetry(
                    attempt = 1,
                    limit = 5,
                    nextAttemptAt = 31_000,
                    cause =
                        RunRetryCause(
                            kind = "timeout",
                            message = "Temporary timeout",
                        ),
                ),
        )

    @Test
    fun `retry counts down locally with ceiling and never shows negative seconds`() {
        assertEquals(retryRun.accountWaitReason, retryNotice(retryRun, 1000))
        assertEquals(
            "Temporary agent error. Retrying in 20 seconds (attempt 1/5).",
            chatWaitNotice(retryRun, 11_100)!!.message,
        )
        assertTrue(retryNotice(retryRun, 30_999)!!.contains("in 1 seconds"))
        assertTrue(retryNotice(retryRun, 31_000)!!.contains("Retrying now"))
        assertTrue(retryNotice(retryRun, 40_000)!!.contains("Retrying now"))
        assertNotNull(retryNotice(retryRun.copy(accountWaitReason = null), 1000))
        assertNotNull(retryNotice(retryRun.copy(accountWaitReason = "  "), 1000))
    }

    @Test
    fun `retry does not hide account capacity or fencing waits and clears on start or cancellation`() {
        assertNull(retryNotice(retryRun.copy(accountRequired = "codex"), 1000))
        listOf("running", "succeeded", "failed", "cancelled", "interrupted").forEach {
            assertNull(retryNotice(retryRun.copy(status = it), 1000))
            assertNull(chatWaitNotice(retryRun.copy(status = it), 1000))
        }
        listOf("Waiting for capacity.", "Waiting for the previous VM to stop.").forEach {
            val run = retryRun.copy(accountWaitReason = it)
            assertNull(retryNotice(run, 1000))
            assertEquals(ChatWaitNotice(it), chatWaitNotice(run, 1000))
        }
        assertEquals(
            "Codex",
            chatWaitNotice(retryRun.copy(accountRequired = "codex"), 1000)!!.account,
        )
    }

    @Test
    fun `missing retry deadline retains the server reason`() {
        listOf<RunRetry?>(null, retryRun.retry!!.copy(nextAttemptAt = null)).forEach {
            val run = retryRun.copy(retry = it)
            assertNull(retryNotice(run, 1000))
            assertEquals(ChatWaitNotice(run.accountWaitReason!!), chatWaitNotice(run, 1000))
        }
    }

    @Test
    fun `retry shared contract decodes nullable and absent records and deadlines`() {
        val decoded =
            wireJson.decodeFromString<ConversationExecution>(
                """{"chatId":"retry","status":"queued","retry":{"attempt":2,"limit":5,"nextAttemptAt":31000,"cause":{"kind":"timeout","message":"Temporary timeout"}}}"""
            )
        assertEquals(31_000L, decoded.retry!!.nextAttemptAt)
        assertEquals("timeout", decoded.retry.cause.kind)
        assertTrue(retryNotice(decoded, 1000)!!.contains("attempt 2/5"))
        assertEquals(
            null,
            wireJson
                .decodeFromString<ConversationExecution>("""{"chatId":"r","status":"queued"}""")
                .retry,
        )
        assertEquals(
            null,
            wireJson
                .decodeFromString<ConversationExecution>(
                    """{"chatId":"r","status":"queued","retry":null}"""
                )
                .retry,
        )
        assertEquals(
            null,
            wireJson
                .decodeFromString<ConversationExecution>(
                    """{"chatId":"r","status":"queued","retry":{"attempt":1,"limit":5,"nextAttemptAt":null,"cause":{"kind":"server","message":"Busy"}}}"""
                )
                .retry!!
                .nextAttemptAt,
        )
    }

    @Test
    fun `exclusive suspension stops working presentation without replacing failures or a user pause`() {
        val reservation =
            ExclusiveReservation(
                id = "reservation",
                nodeId = "node",
                ownerChatId = "owner",
                reason = "Build",
                state = "acquired",
            )
        val running =
            ConversationExecution(
                chatId = "chat",
                status = "running",
                suspendedByExclusive = reservation,
            )
        val chat = Chat(id = "chat", status = "running", execution = running)
        assertEquals(
            ConversationState("Suspendue (exclusivité)", working = false),
            conversationState(chat, "Cairn", BackgroundWait(listOf("Build"), 1), "Site"),
        )
        assertEquals(
            ConversationState("Suspendue (exclusivité)", working = false),
            conversationState(
                chat.copy(execution = null, suspendedByExclusive = reservation),
                "Cairn",
                null,
            ),
        )
        assertEquals("En pause", conversationState(chat.copy(paused = true), "Cairn", null).status)
        assertEquals(
            ConversationState("Échec", working = false, failed = true),
            conversationState(
                chat.copy(execution = running.copy(status = "failed")),
                "Cairn",
                null,
                "Site",
            ),
        )
    }

    @Test
    fun `condition wait distinguishes a result from its fallback deadline`() {
        val condition = buildJsonObject {
            put("type", "task_finished")
            put("chatId", "other-chat")
        }
        val chat =
            Chat(
                id = "chat",
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = "succeeded",
                    ),
                wakeup =
                    wakeupFixture(
                        "wake",
                        "one",
                        "Attendre la CI",
                        420,
                        1,
                        420001,
                        condition = condition,
                    ),
            )
        assertEquals(chat.wakeup, scheduledWakeup(chat))
        assertEquals(
            "Résultat attendu · 7 min max",
            conversationState(chat, "Agent", null, now = 1).status,
        )
        assertTrue(chatDelivery(chat, emptyList()).sending.isEmpty())
        assertNull(scheduledWakeup(chat.copy(paused = true)))
    }

    @Test
    fun `a turn blocking its ready wait is named in the header`() {
        val running = ConversationExecution(chatId = "chat", status = "running")
        val wakeup = wakeupFixture("wake", "one", "Attendre le job", 420, 1, 420001)
        fun chat(state: String) =
            Chat(
                id = "chat",
                execution = running,
                wakeup = wakeup,
                waitResume =
                    build.cairn.contracts.ChatWaitResume(
                        idleSince = 1,
                        requestedAt = null,
                        state = state,
                        wakeupId = "wake",
                    ),
            )
        assertEquals(
            "Attente bloquée",
            conversationState(chat("blocked"), "Agent", null, now = 2).status,
        )
        assertEquals(
            "Agent",
            conversationState(chat("waiting_for_turn"), "Agent", null, now = 2).status,
        )
    }

    @Test
    fun `scheduled wait names the wakeup without inventing a user message`() {
        val chat =
            Chat(
                id = "chat",
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = "succeeded",
                    ),
                wakeup = wakeupFixture("wake", "one", "Attendre la CI", 420, 1, 420001),
            )
        assertEquals(chat.wakeup, scheduledWakeup(chat))
        assertEquals("Reprise dans 7 min", conversationState(chat, "Agent", null, now = 1).status)
        assertEquals(
            "Reprise imminente",
            conversationState(chat, "Agent", null, now = 420001).status,
        )
        assertTrue(chatDelivery(chat, emptyList()).sending.isEmpty())
        assertNull(scheduledWakeup(chat.copy(paused = true)))
        assertNull(scheduledWakeup(chat.copy(lifecycle = "deleted")))
        assertNull(
            scheduledWakeup(
                chat.copy(
                    execution =
                        ConversationExecution(
                            chatId = "chat",
                            status = "running",
                        )
                )
            )
        )
        assertNull(scheduledWakeup(chat.copy(wakeup = null)))
    }

    @Test
    fun `follow-ups stay queued behind a scheduled wait`() {
        val chat =
            Chat(
                id = "chat",
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = "succeeded",
                    ),
                messages = listOf(second),
                wakeup = wakeupFixture("wake", "one", "Attendre la CI", 420, 1, 420001),
            )
        assertEquals(ChatDelivery(emptyList(), listOf(second)), chatDelivery(chat, emptyList()))
        assertEquals(
            second,
            chatDelivery(chat.copy(wakeup = null), emptyList()).sending.single().message,
        )
    }

    @Test
    fun `queued Claude message explains the missing account and clears notice when running`() {
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "queued",
                chatExecution = ChatExecution(messageId = "one"),
                accountWaitReason =
                    "Reconnect your Claude Code account in Connections to continue.",
                accountRequired = "claude",
            )
        val chat = Chat(id = "chat", execution = execution, messages = listOf(first))
        assertEquals("Claude Code", chatWaitNotice(execution)!!.account)
        assertEquals(
            "En attente d’un compte Claude Code",
            chatDelivery(chat, emptyList()).sending.single().label,
        )
        assertNull(chatWaitNotice(execution.copy(status = "running")))
        assertEquals(
            SendingMessage(first, ""),
            chatDelivery(chat.copy(execution = execution.copy(status = "running")), emptyList())
                .sending
                .single(),
        )
    }

    @Test
    fun `other waiting reasons stay visible without a reconnect action`() {
        val reason = "Waiting for the previous execution to stop before recovery."
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "queued",
                accountWaitReason = reason,
                chatExecution = ChatExecution(messageId = "one"),
            )
        assertEquals(ChatWaitNotice(reason), chatWaitNotice(execution))
        // The conversation's notice explains the wait; the message itself says nothing.
        assertEquals(
            SendingMessage(first, "", held = true),
            chatDelivery(
                    Chat(id = "chat", execution = execution, messages = listOf(first)),
                    emptyList(),
                )
                .sending
                .single(),
        )
        assertNull(chatWaitNotice(execution.copy(accountWaitReason = "")))
        assertNull(chatWaitNotice(execution.copy(status = "succeeded")))
    }

    @Test
    fun `idle send is in the transcript but later followups wait`() {
        val delivery =
            chatDelivery(Chat(id = "chat", messages = listOf(first, second)), emptyList())
        assertEquals(listOf("one"), delivery.sending.map { it.message.id })
        assertEquals(listOf("two"), delivery.queued.map { it.id })
    }

    @Test
    fun `dispatch of the first message does not turn it into a queued followup`() {
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "running",
                chatExecution = ChatExecution(messageId = "one"),
            )
        val delivery =
            chatDelivery(
                Chat(id = "chat", execution = execution, messages = listOf(first, second)),
                emptyList(),
            )
        assertEquals("", delivery.sending.single().label)
        assertEquals("two", delivery.queued.single().id)
    }

    @Test
    fun `a paused conversation keeps messages waiting`() {
        val result =
            chatDelivery(Chat(id = "chat", paused = true, messages = listOf(first)), emptyList())
        assertTrue(result.sending.isEmpty())
        assertEquals(first, result.queued.single())
    }

    @Test
    fun `a stopped wait still keeps followups in the editable queue`() {
        val chat =
            Chat(
                id = "chat",
                execution = ConversationExecution(chatId = "chat", status = "cancelled"),
                wakeup = wakeupFixture("wake", "old", "Attendre la CI", 420, 1, 420001),
                messages = listOf(first),
            )
        for (state in listOf("stopping", "environment_lost")) {
            val resume =
                build.cairn.contracts.ChatWaitResume(
                    idleSince = 1,
                    requestedAt = 2,
                    state = state,
                    wakeupId = "wake",
                )
            val held = chatDelivery(chat.copy(waitResume = resume), emptyList())
            assertTrue(held.sending.isEmpty())
            assertEquals(listOf(first), held.queued)
            val unrelated =
                chatDelivery(chat.copy(waitResume = resume.copy(wakeupId = "other")), emptyList())
            assertEquals(first, unrelated.sending.single().message)
        }
    }

    @Test
    fun `returned messages come back only to their author with their choices`() {
        val plan =
            ChatMessage(
                id = "plan",
                text = "Plan it",
                status = "cancelled",
                returnedTo = "alice",
                plan = true,
                provider = "claude",
                model = "opus",
                reasoning = "high",
                speed = "priority",
            )
        val followUp =
            ChatMessage(
                id = "follow",
                text = "Then this",
                status = "cancelled",
                returnedTo = "alice",
            )
        val chat =
            Chat(
                id = "chat",
                messages =
                    listOf(
                        plan,
                        followUp,
                        ChatMessage(
                            id = "bob",
                            text = "Bob",
                            status = "cancelled",
                            returnedTo = "bob",
                        ),
                        ChatMessage(id = "deleted", text = "Gone", status = "cancelled"),
                    ),
            )
        assertEquals(listOf("plan", "follow"), returnedMessages(chat, "alice").map { it.id })
        assertEquals(listOf("follow"), returnedMessages(chat, "alice", setOf("plan")).map { it.id })
        assertTrue(returnedMessages(chat, null).isEmpty())
        val restored = restoredComposer(listOf(plan, followUp), " brouillon ")
        assertEquals("Plan it\n\nThen this\n\nbrouillon", restored.text)
        assertEquals("claude", restored.provider)
        assertEquals("opus", restored.model)
        assertEquals("high", restored.reasoning)
        assertEquals("priority", restored.speed)
        assertTrue(restored.plan)
        assertEquals(
            "Plan it\n\nThen this",
            restoredComposer(listOf(plan, followUp), "Plan it\n\nThen this").text,
        )
        // Only whole blocks count: a short message inside another word still comes back.
        assertEquals(
            "ok\n\nTokens look wrong",
            restoredComposer(listOf(followUp.copy(text = "ok")), "Tokens look wrong").text,
        )
        // A goal comes back as a command, ahead of everything else.
        val goal =
            build.cairn.contracts.ChatGoal(
                createdAt = 1,
                maxTurns = 50,
                note = null,
                objective = "Then this",
                status = "paused",
                turns = 0,
                updatedAt = 1,
            )
        assertEquals(
            "/goal Then this\n\nPlan it\n\nbrouillon",
            restoredComposer(listOf(plan, followUp), "brouillon", goal).text,
        )
        assertEquals(
            "/goal Then this",
            restoredComposer(listOf(followUp), "/goal Then this", goal).text,
        )
    }

    @Test
    fun `a held queue is resumed rather than written to`() {
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "failed",
                error = "Process exited with status 1.",
            )
        val held = Chat(id = "chat", paused = true, execution = execution, messages = listOf(first))
        assertEquals(
            "Process exited with status 1. Reprenez la file pour continuer.",
            conversationError(held),
        )
        assertEquals(
            "Process exited with status 1.",
            conversationError(held.copy(messages = emptyList())),
        )
        assertEquals(
            "La réponse s’est arrêtée avant la fin. Reprenez la file pour continuer.",
            conversationError(held.copy(execution = execution.copy(error = null))),
        )
        // Someone without access to the agent is told nothing to do.
        assertEquals("Process exited with status 1.", conversationError(held, readOnly = true))
        assertEquals(
            "La réponse s’est arrêtée avant la fin.",
            conversationError(held.copy(execution = execution.copy(error = null)), readOnly = true),
        )
    }

    @Test
    fun `the next message resumes only an empty queue paused by a stop or failure`() {
        listOf("failed", "interrupted", "cancelled").forEach {
            val chat =
                Chat(
                    id = "chat",
                    paused = true,
                    execution = ConversationExecution(chatId = "chat", status = it),
                )
            assertTrue(resumesOnSend(chat, 0))
            assertFalse(resumesOnSend(chat, 1))
        }
        val succeeded =
            Chat(
                id = "chat",
                paused = true,
                execution = ConversationExecution(chatId = "chat", status = "succeeded"),
            )
        assertFalse(resumesOnSend(succeeded, 0))
        // A Stop still settling: the execution has not ended yet.
        val stopping =
            Chat(
                id = "chat",
                paused = true,
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = "running",
                        cancelRequestedAt = 1,
                    ),
            )
        assertTrue(resumesOnSend(stopping, 0))
        // Its own message still starting, or steering it already claimed, may be held: Resume
        // then replays the turn first.
        val starting =
            stopping.copy(
                execution =
                    stopping.execution?.copy(
                        chatExecution = ChatExecution(messageId = "turn", text = "Turn")
                    ),
                messages = listOf(ChatMessage(id = "turn", text = "Turn", status = "sending")),
            )
        assertFalse(resumesOnSend(starting, 0))
        val steering =
            stopping.copy(
                messages =
                    listOf(
                        ChatMessage(
                            id = "steer",
                            text = "Steer",
                            status = "sending",
                            mode = "steer",
                        )
                    )
            )
        assertFalse(resumesOnSend(steering, 0))
    }

    @Test
    fun `a message written after a failed or stopped turn starts the next one`() {
        listOf("failed", "interrupted", "cancelled").forEach {
            val execution = ConversationExecution(chatId = "chat", status = it)
            val chat = Chat(id = "chat", execution = execution, messages = listOf(first))
            assertEquals(first, chatDelivery(chat, emptyList()).sending.single().message)
        }
    }

    @Test
    fun `a message resolved on another device does not reappear after reconnect`() {
        for (status in listOf("queued", "sending")) {
            val pending =
                optimisticMessage(
                    first,
                    Chat(id = "chat", messages = listOf(first.copy(status = status))),
                )
            assertEquals(null, pending)
            assertTrue(chatDelivery(Chat(id = "chat"), emptyList(), pending).sending.isEmpty())
        }
    }

    @Test
    fun `a reconnect that missed every row retires only resolved sends`() {
        val chat = Chat(id = "chat", resolvedDeliveryIds = listOf(first.id))
        assertEquals(second, optimisticMessage(second, chat))
        assertEquals(null, optimisticMessage(first, chat))
        assertTrue(chatDelivery(chat, emptyList(), first).sending.isEmpty())
    }

    @Test
    fun `stop overrides recovery and offline node notices`() {
        val stopping = retryRun.copy(cancelRequestedAt = 1, recoveryPending = true)
        assertNull(retryNotice(stopping, 1000))
        for (run in
            listOf(
                stopping.copy(nodeState = "waiting-for-node", accountWaitReason = null),
                stopping.copy(accountWaitReason = "Cairn will retry automatically."),
            )) {
            assertTrue(chatWaitNotice(run)!!.message.contains("Arrêt demandé"))
        }
    }

    @Test
    fun `a disconnected node does not hide an expired recovery`() {
        val expired =
            ConversationExecution(
                chatId = "chat",
                status = "queued",
                nodeState = "waiting-for-node",
                recoveryPending = true,
                accountWaitReason = "Time limit reached.",
            )
        val notice = chatWaitNotice(expired)!!.message
        assertTrue(notice.contains("Time limit reached."))
        assertFalse(notice.contains("automatiquement"))
    }

    @Test
    fun `steer names the active agent and foreground work until delivery`() {
        val execution =
            ConversationExecution(chatId = "chat", status = "running", provider = "claude")
        val steer = first.copy(mode = "steer", status = "sending")
        val chat = Chat(id = "chat", execution = execution, messages = listOf(steer))
        assertEquals(
            "En attente de Claude Code",
            chatDelivery(chat, emptyList()).sending.single().label,
        )
        assertTrue(
            chatDelivery(chat, emptyList(), foregroundSubagent = true)
                .sending
                .single()
                .label
                .contains("sous-agent")
        )
        assertTrue(
            chatDelivery(
                    chat.copy(messages = listOf(steer.copy(status = "cancelled"))),
                    emptyList(),
                    steer,
                )
                .sending
                .isEmpty()
        )
        assertTrue(
            chatWaitNotice(
                    execution.copy(
                        status = "queued",
                        nodeState = "waiting-for-node",
                        recoveryPending = true,
                        accountWaitReason = "Waiting for the previous VM to stop.",
                    )
                )!!
                .message
                .contains("automatiquement")
        )
    }

    @Test
    fun `steering and acknowledgements do not duplicate or expose private replies`() {
        val execution = ConversationExecution(chatId = "chat", status = "running")
        val privateAnswer =
            first.copy(id = "private", questionId = "question", mode = "steer", text = "secret")
        val chat =
            Chat(
                id = "chat",
                execution = execution,
                messages = listOf(first.copy(mode = "steer"), privateAnswer),
            )
        assertEquals(listOf("one"), chatDelivery(chat, emptyList()).sending.map { it.message.id })
        val ack =
            TimelineCard(
                attempt = 0,
                chatId = "chat",
                content =
                    build.cairn.contracts.TimelineContent.A(
                        attachments = emptyList(),
                        messageId = "one",
                        sentAt = 1,
                        text = "Bonjour",
                    ),
                createdAt = 1,
                id = "user:1",
                position = 1,
                revision = 1,
                source = 1,
                turn = 0,
                updatedAt = 1,
            )
        assertTrue(chatDelivery(chat, listOf(ack), first).sending.isEmpty())
    }

    @Test
    fun `local optimistic send and saved message share one identity`() {
        val chat = Chat(id = "chat", messages = listOf(first))
        assertEquals(1, chatDelivery(chat, emptyList(), first).sending.size)
    }

    @Test
    fun `the header stays quiet while the agent works and names a background wait or a failure`() {
        // The ring on the avatar shows work; the subtitle names the project, or the agent without
        // one.
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "running",
                startedAt = 1,
            )
        val chat =
            Chat(id = "chat", agentName = "Cairn", projectName = "Site", execution = execution)
        assertEquals(
            ConversationState("Site", working = true, isPlace = true),
            conversationState(chat, "Cairn", null, "Site"),
        )
        assertEquals(
            ConversationState("Cairn", working = true, isPlace = true),
            conversationState(chat, "Cairn", null, null),
        )
        assertEquals(
            ConversationState("Tâche en arrière-plan", working = true),
            conversationState(chat, "Cairn", BackgroundWait(listOf("Build"), 1), "Site"),
        )
        assertEquals(
            "2 tâches en arrière-plan",
            conversationState(chat, "Cairn", BackgroundWait(listOf("Build", "Lint"), 1), "Site")
                .status,
        )
        // A wait announced earlier does not outlive the execution.
        val failed = chat.copy(execution = execution.copy(status = "failed"))
        assertEquals(
            ConversationState("Échec", working = false, failed = true),
            conversationState(failed, "Cairn", BackgroundWait(listOf("Build"), 1), "Site"),
        )
        assertEquals(
            ConversationState("Interrompue", working = false, failed = true),
            conversationState(
                chat.copy(execution = execution.copy(status = "interrupted")),
                "Cairn",
                null,
                "Site",
            ),
        )
        // A pause stops the ring even while its execution winds down.
        assertEquals(
            ConversationState("En pause", working = false),
            conversationState(chat.copy(paused = true), "Cairn", null, "Site"),
        )
        assertFalse(conversationState(chat.copy(paused = true), "Cairn", null, "En pause").isPlace)
        assertEquals(
            ConversationState("En attente", working = false),
            conversationState(
                chat.copy(execution = execution.copy(status = "queued")),
                "Cairn",
                null,
                "Site",
            ),
        )
        assertEquals(
            ConversationState("Site", working = false, isPlace = true),
            conversationState(
                chat.copy(execution = execution.copy(status = "succeeded")),
                "Cairn",
                null,
                "Site",
            ),
        )
        // A loading conversation stays quiet; a new one already names its project or agent.
        assertEquals(
            ConversationState("", working = false, isPlace = true),
            conversationState(null, "Cairn", null, "Site"),
        )
        assertEquals(
            ConversationState("Site", working = false, isPlace = true),
            conversationState(null, "Cairn", null, "Site", newChat = true),
        )
        assertEquals(
            ConversationState("Cairn", working = false, isPlace = true),
            conversationState(null, "Cairn", null, null, newChat = true),
        )
    }

    @Test
    fun `a failed run explains why the response stopped`() {
        val execution =
            ConversationExecution(
                chatId = "chat",
                status = "failed",
            )
        assertEquals(
            "La réponse s’est arrêtée avant la fin. Envoyez un message pour continuer.",
            conversationError(Chat(id = "chat", execution = execution)),
        )
        assertEquals(
            "Usage limit reached",
            conversationError(
                Chat(id = "chat", execution = execution.copy(error = "Usage limit reached"))
            ),
        )
        // The conversation's own error comes first.
        assertEquals(
            "Upload failed",
            conversationError(
                Chat(
                    id = "chat",
                    execution = execution.copy(error = "Usage limit reached"),
                    error = "Upload failed",
                )
            ),
        )
        assertNull(
            conversationError(Chat(id = "chat", execution = execution.copy(status = "succeeded")))
        )
        assertNull(
            conversationError(
                Chat(id = "chat", execution = execution.copy(error = " ", status = "running"))
            )
        )
        assertNull(conversationError(null))
    }
}
