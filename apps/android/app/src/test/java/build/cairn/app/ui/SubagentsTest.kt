package build.cairn.app.ui

import build.cairn.app.data.Chat
import build.cairn.app.data.ChatEvent
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Mirrors the web subagent cases so both clients fold the same events the same way. */
class SubagentsTest {
    private var serial = 0L
    /** Every event of the test, as the server reads a subagent's steps from them when it opens. */
    private val recorded = mutableListOf<ChatEvent>()

    private fun event(type: String, payload: JsonObject, chatId: String = "run"): ChatEvent {
        val id = ++serial
        return ChatEvent(
                id = id,
                createdAt = id * 1000,
                type = type,
                text = "",
                payload = payload,
                chatId = chatId,
            )
            .also { recorded += it }
    }

    private fun item(type: String, chatId: String = "run", body: JsonObjectBuilder.() -> Unit) =
        event(type, buildJsonObject { put("item", buildJsonObject(body)) }, chatId)

    private fun user(text: String) =
        event(
            "chat.user",
            buildJsonObject {
                put("text", text)
                put("messageId", text)
            },
        )

    private fun subagent(
        type: String,
        id: String,
        chatId: String = "run",
        body: JsonObjectBuilder.() -> Unit = {},
    ) =
        item(type, chatId) {
            put("id", id)
            put("type", "subagent")
            put("name", id)
            put("agent_type", "Explore")
            put("prompt", "Prompt for $id")
            put("status", "in_progress")
            body()
        }

    private fun command(
        id: String,
        command: String,
        parent: String? = null,
        running: Boolean = false,
    ) =
        item(if (running) "item.started" else "item.completed") {
            put("id", id)
            put("type", "command_execution")
            put("command", command)
            if (parent != null) put("parent_id", parent)
            if (running) put("status", "in_progress") else put("exit_code", 0)
        }

    private fun message(id: String, text: String, parent: String? = null) =
        item("item.completed") {
            put("id", id)
            put("type", if (parent == null) "agent_message" else "subagent_message")
            put("text", text)
            if (parent != null) put("parent_id", parent)
        }

    private fun turn(type: String) = event(type, buildJsonObject { put("type", type) })

    private fun teams(events: List<ChatEvent>) =
        fixtureEntries(events, chat = true).filter { it.agents.isNotEmpty() }.map { it.agents }

    /** The steps the subagent shows once opened. */
    private fun Subagent.commands() =
        withOpenedSteps(recorded).steps.map {
            (it as SubagentStep.Action).activity.command to it.activity.state
        }

    @Test
    fun `a shortened prompt and report name the events that hold them whole`() {
        fun agent(type: String, block: JsonObjectBuilder.() -> Unit) =
            item(type) {
                put("id", "agent")
                put("type", "subagent")
                put("name", "Reviewer")
                block()
            }
        val started =
            agent("item.started") {
                put("prompt", "Review…")
                put("status", "in_progress")
                put("detail_omitted", true)
            }
        // A working subagent's updates repeat its shortened prompt: the first event still holds it.
        val update =
            agent("item.updated") {
                put("prompt", "Review…")
                put("status", "in_progress")
                put("activity", "Reading")
                put("detail_omitted", true)
            }
        val done =
            agent("item.completed") {
                put("result", "Short report")
                put("status", "completed")
            }
        val reviewer = teams(listOf(started, update, done)).single().single()
        assertEquals(started.id, reviewer.promptEvent)
        assertEquals(0L, reviewer.resultEvent)
    }

    @Test
    fun `a resumed report with the same preview opens the new event`() {
        fun report() =
            subagent("item.updated", "reviewer") {
                put("status", "completed")
                put("result", "a".repeat(320) + "…")
                put("detail_omitted", true)
            }

        val first = report()
        val resumed =
            subagent("item.updated", "reviewer") {
                put("resumed", true)
                put("result", JsonNull)
            }
        val latest = report()

        val working = teams(listOf(first, resumed)).single().single()
        assertEquals(first.id, working.resultEvent)
        val finished = teams(listOf(first, resumed, latest)).single().single()
        assertEquals(latest.id, finished.resultEvent)
    }

    @Test
    fun `proposal approval keeps the completed source separate from its presentation key`() {
        fun proposed(kind: String, text: String, parent: String? = null) =
            item(kind) {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", text)
                put("request_id", "request-a")
                if (parent != null) put("parent_id", parent)
            }
        val started = proposed("item.started", "Draft approach")
        val completed = proposed("item.completed", "Reviewed approach")
        val replay = completed.copy(id = ++serial)
        val child = proposed("item.completed", "Child approach", "Research")
        val initial = timelineEntries(listOf(started), chat = true).single { it.proposal }
        assertNull(initial.proposalSourceId)
        val paired = timelineEntries(listOf(started, completed), chat = true).single { it.proposal }
        assertEquals(initial.key, paired.key)
        assertEquals(started.id, paired.events.single().id)
        assertEquals("run:${completed.id}", paired.proposalSourceId)
        assertEquals(listOf(started.id, completed.id), paired.sourceIds.getValue(started.id))
        // Reopened history may start at the completion; a receipt can replay it later.
        val reopened = timelineEntries(listOf(completed), chat = true).single { it.proposal }
        assertEquals(paired.proposalSourceId, reopened.proposalSourceId)
        val replayed =
            timelineEntries(listOf(started, completed, replay, child), chat = true).single {
                it.proposal
            }
        assertEquals(initial.key, replayed.key)
        assertEquals("run:${replay.id}", replayed.proposalSourceId)
        assertEquals(
            listOf(started.id, completed.id, replay.id),
            replayed.sourceIds.getValue(started.id),
        )
    }

    @Test
    fun `proposal replay preserves its authored request boundary`() {
        val initial = user("request-a")
        fun proposal(request: String?) =
            item("item.completed") {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", "Approach")
                put("request_id", request?.let(::JsonPrimitive) ?: JsonNull)
            }
        val start = turn("turn.started")
        val completed = proposal("request-a")
        val end = turn("turn.completed")
        val before = listOf(initial, start, completed, end)
        val original = timelineEntries(before, chat = true).single { it.proposal }
        assertEquals("run:${completed.id}", proposedPlanApproval(before))
        val clarification = user("request-b")
        val replay = proposal("request-a")
        val restored = before + listOf(clarification, replay)
        val folded = timelineEntries(restored, chat = true).single { it.proposal }
        assertEquals(original.key, folded.key)
        assertEquals(completed.id, folded.events.single().id)
        assertEquals(listOf(completed.id, replay.id), folded.sourceIds.getValue(completed.id))
        assertEquals("run:${replay.id}", folded.proposalSourceId)
        assertNull(proposedPlanApproval(restored))
        assertNull(proposedPlanApproval(listOf(clarification, replay)))
        assertNull(proposedPlanApproval(listOf(proposal(null))))
        val revised = proposal("request-b")
        assertEquals("run:${revised.id}", proposedPlanApproval(listOf(clarification, revised)))
        assertEquals("run:${revised.id}", proposedPlanApproval(listOf(revised)))
    }

    @Test
    fun `proposal folding separates authored requests runs and child parents`() {
        fun proposal(request: String, run: String = "run", parent: String? = null) =
            item("item.completed", run) {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", request)
                put("request_id", request)
                if (parent != null) put("parent_id", parent)
            }
        val first = proposal("request-a")
        val second = proposal("request-b")
        val otherRun = proposal("request-a", "other-run")
        val child = proposal("request-a", parent = "Research")
        val otherChild = proposal("request-a", parent = "Review")
        val replay = proposal("request-a")
        val timeline =
            timelineEntries(listOf(first, second, otherRun, child, otherChild, replay), chat = true)
        val proposals = timeline.filter { it.proposal }
        assertEquals(
            listOf(first.id, second.id, otherRun.id),
            proposals.map { it.events.single().id },
        )
        assertEquals("run:${replay.id}", proposals.first().proposalSourceId)
        // Proposals of subagents outside the loaded history are their steps, not the agent's.
        assertEquals(
            emptyList<ChatEvent>(),
            timeline.filterNot { it.proposal }.flatMap { it.events },
        )
    }

    @Test
    fun `legacy proposal folding stays within its turn and completed requests bind their starts`() {
        fun proposal(type: String, request: String? = null) =
            item(type) {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", "Approach")
                if (request != null) put("request_id", request)
            }
        val started = proposal("item.started")
        val completed = proposal("item.completed", "request-a")
        val end = turn("turn.completed")
        val nextLegacy = proposal("item.completed")
        val failed = turn("turn.failed")
        val followingLegacy = proposal("item.completed")
        val replay = proposal("item.completed", "request-a")
        val proposals =
            timelineEntries(
                    listOf(started, completed, end, nextLegacy, failed, followingLegacy, replay),
                    chat = true,
                )
                .filter { it.proposal }
        assertEquals(
            listOf(started.id, nextLegacy.id, followingLegacy.id),
            proposals.map { it.events.single().id },
        )
        assertEquals(
            listOf(started.id, completed.id, replay.id),
            proposals.first().sourceIds.getValue(started.id),
        )
        assertEquals("run:${replay.id}", proposals.first().proposalSourceId)
    }

    @Test
    fun `unattributed proposal is not eligible for approval`() {
        val unattributed =
            item("item.completed") {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", "Reviewed approach")
            }
        val second = user("request-b")
        assertNull(proposedPlanApproval(listOf(second, unattributed)))
        assertNull(proposedPlanApproval(listOf(unattributed)))
    }

    @Test
    fun `proposal approval follows completed event order across steering and older pages`() {
        val started =
            item("item.started") {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", "Draft")
            }
        val steering = user("Clarify the approach")
        val completed =
            item("item.completed") {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", "Clarified approach")
                put("request_id", "Clarify the approach")
            }
        assertEquals("run:${completed.id}", proposedPlanApproval(listOf(steering, completed)))
        assertEquals(
            "run:${completed.id}",
            proposedPlanApproval(listOf(started, steering, completed)),
        )
        assertEquals(
            started.id,
            timelineEntries(listOf(started, steering, completed), chat = true)
                .first { it.proposal }
                .events
                .single()
                .id,
        )
        val empty =
            item("item.started") {
                put("id", "new-plan")
                put("type", "proposed_plan")
                put("text", "")
            }
        assertNull(proposedPlanApproval(listOf(started, steering, completed, empty)))
        assertNull(
            proposedPlanApproval(listOf(started, steering, completed, user("Later request")))
        )
    }

    @Test
    fun `child proposals remain activity rather than conversation approval`() {
        fun proposal(parent: String?) =
            item("item.completed") {
                put("id", "plan")
                put("type", "proposed_plan")
                put("text", if (parent == null) "Parent approach" else "Partial child approach")
                if (parent != null) put("parent_id", parent)
            }
        for (childLast in listOf(false, true)) {
            val own = proposal(null)
            val child = proposal("Research")
            val timeline =
                timelineEntries(
                    listOf(
                        subagent("item.started", "Research"),
                        if (childLast) own else child,
                        if (childLast) child else own,
                    ),
                    chat = true,
                )
            assertEquals(listOf(own), timeline.filter { it.proposal }.flatMap { it.events })
            val agent = timeline.flatMap { it.agents }.single()
            val step = agent.withOpenedSteps(recorded).steps.single() as SubagentStep.Action
            assertEquals("Partial child approach", step.activity.output)
            // Pagination may omit the spawning event, but cannot promote a child: it stays the
            // step of a subagent, out of the agent's own timeline.
            val orphan = timelineEntries(listOf(child), chat = true)
            assertTrue(orphan.isEmpty())
            assertEquals("Partial child approach", presentActivity(child).output)
            val paginated =
                timelineEntries(
                    if (childLast) listOf(own, child) else listOf(child, own),
                    chat = true,
                )
            assertEquals(listOf(own), paginated.filter { it.proposal }.flatMap { it.events })
            assertEquals(
                emptyList<ChatEvent>(),
                paginated.filterNot { it.proposal }.flatMap { it.events },
            )
        }
    }

    @Test
    fun `groups subagents started together and keeps their steps and messages out of the reply`() {
        val timeline =
            fixtureEntries(
                listOf(
                    user("Audit the webhooks"),
                    message("intro", "Starting two subagents."),
                    subagent("item.started", "Webhooks"),
                    subagent("item.started", "Tests"),
                    command("grep", "rg -n webhook", parent = "Webhooks"),
                    message("note", "Found three handlers.", parent = "Webhooks"),
                    subagent("item.updated", "Webhooks") { put("activity", "Reading webhook.rs") },
                    subagent("item.completed", "Tests") {
                        put("status", "completed")
                        put("result", "All billing tests pass.")
                        put("duration_ms", 4200)
                        put("tokens", 1510)
                    },
                    message("reply", "Waiting for the webhook audit."),
                ),
                chat = true,
            )

        assertEquals(
            listOf("message", "message", "team", "message"),
            timeline.map {
                if (it.agents.isNotEmpty()) "team" else if (it.message) "message" else "activity"
            },
        )
        val (webhooks, tests) = timeline[2].agents
        assertEquals(SubagentState.RUNNING, webhooks.state)
        assertEquals("Explore", webhooks.type)
        assertEquals("Prompt for Webhooks", webhooks.prompt)
        assertEquals("Reading webhook.rs", webhooks.activity)
        assertEquals("Found three handlers.", webhooks.message)
        assertEquals(listOf("rg -n webhook" to "Terminé"), webhooks.commands())
        assertEquals(SubagentState.DONE, tests.state)
        assertEquals("All billing tests pass.", tests.result)
        assertEquals(1510L, tests.tokens)
        assertEquals(4200L, tests.durationMs)
    }

    @Test
    fun `keeps the agent steps around a team in their order`() {
        val timeline =
            fixtureEntries(
                listOf(
                    command("read", "cat README.md"),
                    subagent("item.started", "Review"),
                    command("test", "pnpm test"),
                ),
                chat = true,
            )
        assertEquals(
            listOf("cat README.md", "team", "pnpm test"),
            timeline.map {
                if (it.agents.isNotEmpty()) "team" else presentActivity(it.events.single()).command
            },
        )
    }

    @Test
    fun `a resumed subagent keeps its row, steps and new report`() {
        val (agent) =
            teams(
                    listOf(
                        subagent("item.started", "reviewer"),
                        message("first", "Looks good.", parent = "reviewer"),
                        subagent("item.completed", "reviewer") {
                            put("status", "completed")
                            put("result", "Looks good.")
                            put("task_id", "task-review")
                            put("run_id", "run-1")
                        },
                        subagent("item.updated", "reviewer") {
                            put("resumed", true)
                            put("run_id", "run-2")
                        },
                        message("second", "Docs are fine too.", parent = "reviewer"),
                        subagent("item.updated", "reviewer") {
                            put("status", "completed")
                            put("result", "Docs are fine too.")
                            put("run_id", "run-2")
                        },
                    )
                )
                .single()
        assertEquals("run:reviewer", agent.id)
        assertTrue(agent.resumed)
        assertEquals(SubagentState.DONE, agent.state)
        assertEquals("Docs are fine too.", agent.result)
        assertEquals("task-review", agent.taskId)
    }

    @Test
    fun `clears the previous report and message when a subagent starts a follow-up`() {
        val (agent) =
            teams(
                    listOf(
                        subagent("item.started", "worker"),
                        message("reply", "Old report", parent = "worker"),
                        subagent("item.completed", "worker") {
                            put("status", "completed")
                            put("result", "Old report")
                        },
                        subagent("item.updated", "worker") { put("result", "") },
                    )
                )
                .single()
        assertEquals(SubagentState.RUNNING, agent.state)
        assertEquals("", agent.result)
        assertEquals("", agent.message)
    }

    @Test
    fun `folds early lifecycle activity into its spawn without losing metadata or steps`() {
        val timeline =
            fixtureEntries(
                listOf(
                    subagent("item.started", "spawn"),
                    item("item.started") {
                        put("id", "early")
                        put("type", "subagent")
                        put("name", "worker")
                        put("status", "in_progress")
                    },
                    command("read", "pwd", parent = "early"),
                    subagent("item.completed", "spawn") {
                        put("replaces_id", "early")
                        put("name", "worker")
                    },
                    subagent("item.updated", "spawn") {
                        put("replaces_id", "early")
                        put("status", "completed")
                        put("result", "Done")
                    },
                ),
                chat = true,
            )
        val agent = timeline.single().agents.single()
        assertEquals("Prompt for spawn", agent.prompt)
        assertEquals("Done", agent.result)
        assertEquals("Explore", agent.type)
        assertEquals(listOf("pwd" to "Terminé"), agent.commands())
    }

    @Test
    fun `keeps child step identities stable across parent turns and separate between siblings`() {
        val (first, second) =
            teams(
                    listOf(
                        subagent("item.started", "First"),
                        subagent("item.started", "Second"),
                        command("command", "pwd", parent = "First", running = true),
                        command("command", "ls", parent = "Second"),
                        turn("turn.started"),
                        command("command", "pwd", parent = "First"),
                    )
                )
                .single()
        val completed = first.withOpenedSteps(recorded).steps.single() as SubagentStep.Action
        assertEquals(3000L, completed.activity.durationMs)
        assertEquals(listOf("pwd" to "Terminé"), first.commands())
        assertEquals(listOf("ls" to "Terminé"), second.commands())
    }

    @Test
    fun `keeps one row per subagent across turns`() {
        val agent =
            teams(
                    listOf(
                        subagent("item.completed", "Background") { put("background", true) },
                        turn("turn.started"),
                        subagent("item.updated", "Background") {
                            put("background", true)
                            put("status", "completed")
                            put("result", "Done later")
                        },
                    )
                )
                .single()
                .single()
        assertEquals("Done later", agent.result)
        assertTrue(agent.background)
    }

    @Test
    fun `keeps unfinished subagents stopped after another execution starts`() {
        val agents =
            teams(
                    listOf(
                        subagent("item.started", "Previous"),
                        command("unfinished", "pnpm test", parent = "Previous", running = true),
                        turn("turn.failed"),
                        event("turn.started", buildJsonObject {}, chatId = "next-run"),
                        subagent("item.started", "Previous", chatId = "next-run"),
                    )
                )
                .flatten()
        assertEquals(listOf(SubagentState.STOPPED, SubagentState.RUNNING), agents.map { it.state })
        assertEquals(listOf("pnpm test" to "Arrêté"), agents[0].commands())
    }

    @Test
    fun `marks failed and stopped subagents`() {
        val agents =
            teams(
                    listOf(
                        subagent("item.completed", "Broken") {
                            put("status", "failed")
                            put("result", "Permission denied")
                        },
                        subagent("item.completed", "Closed") { put("status", "stopped") },
                    )
                )
                .single()
        assertEquals(listOf(SubagentState.FAILED, SubagentState.STOPPED), agents.map { it.state })
        assertEquals(
            listOf("Permission denied", "Arrêté avant d’avoir rendu compte"),
            agents.map { it.summary(true) },
        )
    }

    @Test
    fun `names Codex subagent tools and keeps orphaned messages readable`() {
        val timeline =
            fixtureEntries(
                listOf(
                    item("item.completed") {
                        put("id", "close")
                        put("type", "collab_tool_call")
                        put("tool", "closeAgent")
                        put("prompt", JsonNull)
                        put("status", "completed")
                    },
                    message("lost", "From an unloaded subagent", parent = "missing"),
                )
            )
        assertEquals(
            listOf("Sous-agent fermé", "Message d’un sous-agent"),
            timeline.single().events.map { presentActivity(it).title },
        )
    }

    @Test
    fun `finds the subagents of the current request and what each one does`() {
        val timeline =
            fixtureEntries(
                listOf(
                    user("First"),
                    subagent("item.completed", "Earlier") {
                        put("status", "completed")
                        put("result", "## Findings\nAll good")
                    },
                    user("Second"),
                    subagent("item.started", "Webhooks") { put("activity", "Reading webhook.rs") },
                    message("note", "Meanwhile…"),
                    subagent("item.started", "Tests"),
                ),
                chat = true,
            )
        val current = currentSubagents(timeline)
        assertEquals(listOf("Webhooks", "Tests"), current.map { it.name })
        assertEquals(listOf("Reading webhook.rs", "Démarrage…"), current.map { it.summary(true) })
        // Once the run ends, a subagent that never reported shows as stopped.
        assertEquals(SubagentState.STOPPED, current[0].state(false))
        assertEquals("Findings", subagentTeams(timeline).first().single().summary(false))
    }

    @Test
    fun `keeps earlier workers and nested children reachable after another user message`() {
        val timeline =
            fixtureEntries(
                listOf(
                    user("First"),
                    subagent("item.started", "Earlier"),
                    subagent("item.completed", "Done") { put("status", "completed") },
                    subagent("item.started", "Nested") { put("parent_id", "Earlier") },
                    user("Keep going"),
                    subagent("item.started", "New"),
                ),
                chat = true,
            )
        assertEquals(listOf("Earlier", "New"), currentSubagents(timeline).map { it.name })
        assertFalse(canGroupSubagents(currentSubagents(timeline), subagentTeams(timeline)))
        assertEquals(
            listOf(listOf("Earlier", "Done"), listOf("New")),
            subagentTeams(timeline).map { team -> team.map { it.name } },
        )
        // A nested subagent is among the steps of its parent, reachable once the parent opens.
        val earlier = subagentTeams(timeline).first().map { it.withOpenedSteps(recorded) }
        assertEquals(
            listOf(listOf("Earlier", "Done"), listOf("Nested")),
            earlier.withNestedTeams().map { team -> team.map { it.name } },
        )
        // Until then, it is what its parent does.
        assertEquals("Sous-agent · Nested", subagentTeams(timeline).first().first().summary(true))
    }

    @Test
    fun `tells that the agent waits for its subagents`() {
        val events =
            listOf(
                user("Audit"),
                subagent("item.started", "Webhooks"),
                subagent("item.started", "Tests"),
            )
        val both = workingStep(events, "Claude", null)
        assertEquals("En attente de 2 sous-agents", both.title)
        assertEquals("Webhooks · Tests", both.detail)
        assertTrue(both.subagents)

        val one = events + subagent("item.completed", "Tests") { put("status", "completed") }
        assertEquals("En attente d’un sous-agent", workingStep(one, "Claude", null).title)
        assertEquals("Webhooks", workingStep(one, "Claude", null).detail)

        // A subagent's own step does not count as the agent's latest step.
        val child = one + command("grep", "rg -n webhook", parent = "Webhooks", running = true)
        assertEquals("En attente d’un sous-agent", workingStep(child, "Claude", null).title)

        val acting = one + command("lint", "pnpm lint", running = true)
        assertFalse(workingStep(acting, "Claude", null).subagents)
    }

    @Test
    fun `replaces an explicit wait only when every awaited task is represented in the bar`() {
        val events =
            listOf(
                subagent("item.completed", "Worker") {
                    put("background", true)
                    put("task_id", "worker-task")
                }
            )
        val agents = currentSubagents(fixtureEntries(events, chat = true))
        assertTrue(waitingForSubagents(listOf("worker-task"), agents))
        assertFalse(
            waitingForSubagents(
                listOf("worker-task", "build-task"),
                agents,
            )
        )
        assertFalse(waitingForSubagents(emptyList(), agents))
    }

    @Test
    fun `team keys stay stable as subagents report`() {
        val start = listOf(subagent("item.started", "Review"))
        val later =
            start +
                command("grep", "rg -n TODO", parent = "Review") +
                subagent("item.completed", "Review") { put("status", "completed") }
        val keys = TimelineKeys()
        val first = keys.stabilize("h", fixtureEntries(start, chat = true))
        val second = keys.stabilize("h", fixtureEntries(later, chat = true))
        assertEquals(first.map { it.key }, second.map { it.key })
        assertEquals(SubagentState.DONE, second.single().agents.single().state)
    }

    @Test
    fun `loading older turns preserves subagent identities and team keys`() {
        val older = listOf(turn("turn.started"))
        val recent =
            listOf(
                turn("turn.started"),
                subagent("item.started", "Review"),
                subagent("item.started", "Nested") { put("parent_id", "Review") },
            )
        val keys = TimelineKeys()
        val first = keys.stabilize("h", fixtureEntries(recent, chat = true))
        val paged = keys.stabilize("h", fixtureEntries(older + recent, chat = true))

        assertEquals(
            subagentTeams(first).flatten().map { it.id },
            subagentTeams(paged).flatten().map { it.id },
        )
        assertEquals(
            first.filter { it.agents.isNotEmpty() }.map { it.key },
            paged.filter { it.agents.isNotEmpty() }.map { it.key },
        )
    }

    @Test
    fun `loading an earlier teammate preserves the team key until history resets`() {
        val older = listOf(message("older", "Earlier reply"), subagent("item.started", "Earlier"))
        val recent = listOf(subagent("item.started", "Review"))
        val keys = TimelineKeys()
        val first = keys.stabilize("h", fixtureEntries(recent, chat = true)).single()
        val paged =
            keys.stabilize("h", fixtureEntries(older + recent, chat = true)).single {
                it.agents.isNotEmpty()
            }

        assertEquals(first.key, paged.key)
        assertEquals(listOf("Earlier", "Review"), paged.agents.map { it.name })
        val reset =
            keys.stabilize("new-history", fixtureEntries(older + recent, chat = true)).single {
                it.agents.isNotEmpty()
            }
        assertFalse(first.key == reset.key)
    }

    @Test
    fun `teams that split after pagination retain distinct identities`() {
        val (earlier, recent) =
            teams(
                    listOf(
                        subagent("item.started", "Earlier"),
                        subagent("item.started", "Review"),
                    )
                )
                .single()
        val keys = SubagentTeamKeys()
        val first = keys.stabilize(listOf(listOf(recent))).single()
        assertEquals(first, keys.stabilize(listOf(listOf(earlier, recent))).single())
        val split = keys.stabilize(listOf(listOf(earlier), listOf(recent)))
        assertEquals(2, split.distinct().size)
        assertEquals(split, keys.stabilize(listOf(listOf(earlier), listOf(recent))))
    }

    @Test
    fun `initials and details read like the web`() {
        assertEquals("CR", subagentInitials("Code review"))
        assertEquals("EX", subagentInitials("explore"))
        assertEquals("·", subagentInitials("—"))
        val agent =
            teams(
                    listOf(
                        subagent("item.completed", "Audit") {
                            put("status", "completed")
                            put("model", "claude-sonnet-5")
                            put("tool_uses", 1)
                            put("tokens", 12)
                        }
                    )
                )
                .single()
                .single()
        assertEquals("claude-sonnet-5 · 1 utilisation d’outil · 12 jetons", agent.details())
    }

    private fun delegated(chatId: String) =
        event(
            "chat.delegated",
            buildJsonObject {
                put("chatId", chatId)
                put("title", "Task $chatId")
                put("agentName", "Reviewer")
                put("provider", "codex")
                put("model", "gpt-5.5")
                put("task", "Review for $chatId")
            },
        )

    @Test
    fun `tasks delegated together form one team followed through their conversations`() {
        val events = listOf(user("Review it"), delegated("a"), delegated("b"), delegated("a"))
        val team = teams(events).single()
        assertEquals(listOf("a", "b"), team.map { it.delegation?.chatId })
        assertEquals("Task a", team.first().name)
        assertEquals("Review for a", team.first().prompt)
        assertEquals("gpt-5.5", team.first().model)
        // A delegated task keeps working after the requester's turn ends.
        assertEquals(SubagentState.RUNNING, team.first().state(active = false))

        fun follow(chat: Chat?) = team.first().followed(chat).let { it.state to it.summary(false) }
        val chat = Chat(id = "a", status = "running")
        assertEquals(SubagentState.RUNNING to "En cours", follow(chat))
        assertEquals(
            SubagentState.RUNNING to "En attente d’un runner",
            follow(chat.copy(status = "queued")),
        )
        assertEquals(
            SubagentState.STOPPED to "Arrêtée",
            follow(chat.copy(status = "idle")),
        )
        assertEquals(
            SubagentState.RUNNING to "Pose une question",
            follow(chat.copy(status = "succeeded", pendingQuestions = 1)),
        )
        assertEquals(
            SubagentState.DONE to "2 findings",
            follow(chat.copy(status = "succeeded", preview = "2 findings")),
        )
        assertEquals(
            SubagentState.DONE to "A rendu compte",
            follow(chat.copy(status = "succeeded")),
        )
        assertEquals(
            SubagentState.STOPPED to "Arrêtée",
            follow(chat.copy(status = "cancelled", paused = true)),
        )
        assertEquals(SubagentState.FAILED to "Échec", follow(chat.copy(status = "failed")))
        assertEquals(
            SubagentState.STOPPED to "Arrêtée",
            follow(chat.copy(status = "succeeded", paused = true, pendingQuestions = 1)),
        )
        assertEquals(
            SubagentState.STOPPED to "Arrêtée",
            follow(chat.copy(paused = true, pendingQuestions = 2)),
        )
        assertEquals(SubagentState.STOPPED to "Conversation supprimée", follow(null))
        assertEquals("", team.first().elapsed(active = true, now = 10_000))
    }

    @Test
    fun `a cached delegation waits for the conversation list before showing deletion`() {
        val timeline = fixtureEntries(listOf(delegated("a")), chat = true)
        val pending = timeline.followingDelegations(null).single().agents.single()
        assertEquals(SubagentState.LOADING, pending.state(active = false))
        assertEquals("Vérification de l’état de la conversation…", pending.summary(false))

        val missing = timeline.followingDelegations(emptyList()).single().agents.single()
        assertEquals(SubagentState.STOPPED, missing.state(active = false))
        assertEquals("Conversation supprimée", missing.summary(false))
    }

    @Test
    fun `interleaved delegation calls form one team while failed calls stay visible`() {
        fun call(type: String, id: String, qualified: Boolean, status: String) =
            item(type) {
                put("id", id)
                put("type", "mcp_tool_call")
                put(
                    "tool",
                    if (qualified) "mcp__cairn_workspace__delegate_task" else "delegate_task",
                )
                if (!qualified) put("server", "cairn_workspace")
                put("status", status)
            }
        val events =
            listOf(
                user("Review it"),
                call("item.started", "call-a", true, "in_progress"),
                delegated("a"),
                call("item.completed", "call-a", true, "completed"),
                call("item.started", "call-b", false, "in_progress"),
                delegated("b"),
                call("item.completed", "call-b", false, "completed"),
            )
        val timeline = fixtureEntries(events, chat = true)
        assertEquals(2, timeline.size)
        assertEquals(listOf("a", "b"), timeline.last().agents.map { it.delegation?.chatId })
        val failed = call("item.completed", "call-c", true, "failed")
        val withFailure = fixtureEntries(events + failed, chat = true)
        assertTrue(withFailure.last().events.contains(failed))
        assertTrue(presentActivity(failed).failed)
    }

    @Test
    fun `earlier delegated tasks stay with the request that started them`() {
        val timeline =
            fixtureEntries(listOf(user("First"), delegated("a"), user("Second")), chat = true)
        assertTrue(currentSubagents(timeline).isEmpty())
        val followed = timeline.followingDelegations(listOf(Chat(id = "a", status = "succeeded")))
        assertEquals(
            SubagentState.DONE,
            followed.single { it.agents.isNotEmpty() }.agents.single().state,
        )
    }
}
