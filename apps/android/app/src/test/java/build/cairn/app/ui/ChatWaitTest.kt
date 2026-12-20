package build.cairn.app.ui

import build.cairn.app.data.*
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

private const val IMMEDIATE_WAIT_RESULT = "Wait condition already completed"

class ChatWaitTest {
    @Test
    fun `only a blocked turn offers to stop it and resume with the result`() {
        fun resume(state: String) =
            build.cairn.contracts.ChatWaitResume(
                idleSince = 1_000,
                requestedAt = null,
                state = state,
                wakeupId = "wake",
            )
        assertNull(waitResumeView(null))
        val waiting = waitResumeView(resume("waiting_for_turn"), 2_000)!!
        assertFalse(waiting.canResume)
        assertEquals("Prêt à reprendre · fin du tour en cours attendue", waiting.title)
        val blocked = waitResumeView(resume("blocked"), 2_000)!!
        assertTrue(blocked.canResume)
        assertEquals("Le tour précédent bloque la reprise", blocked.title)
        assertTrue(blocked.detail.contains(wakeTime(1_000, 2_000)))
        assertFalse(waitResumeView(resume("stopping"), 2_000)!!.canResume)
        val lost = waitResumeView(resume("environment_lost"), 2_000)!!
        assertEquals("L’environnement précédent est indisponible", lost.title)
        assertFalse(lost.canResume)
    }

    @Test
    fun `a saved observation keeps the controls for a blocked active wait`() {
        val pending = wakeup()
        val result = buildJsonObject {
            put("state", "completed")
            put("type", "task_finished")
        }
        val state =
            waitProgress(
                ActivityWait(pending),
                LiveWait(
                    wakeup = pending.withWaitProgress(observation = result),
                    paused = false,
                    settled = false,
                    resume =
                        build.cairn.contracts.ChatWaitResume(
                            idleSince = 1_000,
                            requestedAt = null,
                            state = "blocked",
                            wakeupId = pending.id,
                        ),
                ),
            )
        assertEquals(result, state.observation)
        assertTrue(state.pending)
        assertFalse(state.finished)
    }

    @Test
    fun `an interrupted job stays unsuccessful when its TERM handler exits zero`() {
        for (flag in listOf("stopped", "timedOut")) {
            val observed = buildJsonObject {
                put("state", "completed")
                put("type", "job_finished")
                putJsonObject("jobResult") {
                    put("state", "finished")
                    putJsonObject("receipt") {
                        put("exitCode", 0)
                        put(flag, true)
                    }
                }
            }
            assertEquals(WaitTone.ERROR, waitOutcome(observed)?.tone)
        }
    }

    @Test
    fun `background result shows exit duration and bounded log`() {
        val observed = buildJsonObject {
            put("state", "completed")
            put("type", "job_finished")
            putJsonObject("jobResult") {
                put("state", "finished")
                putJsonObject("receipt") {
                    put("exitCode", 7)
                    put("elapsedMs", 1200)
                    put("logTail", "last line")
                }
            }
        }
        assertEquals(
            WaitOutcome(
                WaitTone.ERROR,
                "Le travail de fond s’est arrêté",
                "Code 7 · 1200 ms\nlast line",
            ),
            waitOutcome(observed),
        )
    }

    @Test
    fun `a recorded receipt stays visible separately from a retired wait deadline`() {
        val condition = buildJsonObject {
            put("type", "job_finished")
            put("jobId", "job")
        }
        val receipt = buildJsonObject {
            put("state", "finished")
            putJsonObject("receipt") {
                put("exitCode", 0)
                put("elapsedMs", 1200)
            }
        }
        val late = buildJsonObject {
            put("state", "timed_out")
            put("type", "job_finished")
            put("jobResult", receipt)
        }
        assertEquals(
            WaitOutcome(
                WaitTone.WARNING,
                "Échéance atteinte sans résultat",
                "Reçu enregistré après l’échéance · Le travail de fond est terminé · Code 0 · 1200 ms\n",
            ),
            waitOutcome(late),
        )

        val group = buildJsonObject {
            put("type", "group")
            put("mode", "all")
            put("conditions", JsonArray(listOf(condition)))
        }
        val final = groupResult("timed_out", "all", JsonNull)
        val observed = JsonObject(late + ("state" to JsonPrimitive("completed")))
        val recorded =
            wakeup(group)
                .withWaitProgress(
                    members = JsonArray(listOf(buildJsonObject { put("observation", observed) }))
                )
        assertNull(waitMembers(recorded, final).single().outcome)
        assertEquals(
            "Le travail de fond est terminé",
            waitMembers(recorded, final, retired = true).single().outcome?.title,
        )
    }

    @Test
    fun `a late engine turn start keeps waits after final replies and before the next turn`() {
        for (type in listOf("chat.wait", "chat.sleep", "run.wait")) {
            val scheduled = wakeup()
            fun message(text: String) =
                event(
                    "item.completed",
                    buildJsonObject {
                        putJsonObject("item") {
                            put("id", "message-$id")
                            put("type", "agent_message")
                            put("text", text)
                        }
                    },
                )
            val turn =
                listOf(
                    event(type, scheduled.json()),
                    event("turn.started", buildJsonObject {}),
                    message("Je reprends après le résultat."),
                )
            fun shape(events: List<ChatEvent>) =
                fixtureEntries(events, chat = true, pendingWakeup = scheduled).map {
                    if (it.wait != null) "wait" else if (it.message) "message" else "activity"
                }
            assertEquals(type, listOf("message", "wait"), shape(turn))
            val completed = turn + event("turn.completed", buildJsonObject {})
            assertEquals(type, listOf("message", "wait"), shape(completed))
            assertEquals(
                type,
                listOf("message", "wait", "message"),
                shape(
                    completed +
                        listOf(
                            event(
                                if (type == "run.wait") "run.wakeup" else "chat.wakeup",
                                scheduled.json(),
                            ),
                            event("turn.started", buildJsonObject {}),
                            message("Le résultat est arrivé."),
                        )
                ),
            )
        }
    }

    // A plugin's condition: only the plugin knows what its fields mean.
    private val checks = buildJsonObject {
        put("type", "github_pr_checks")
        put("pluginId", "github")
        put("projectId", "project")
        put("prNumber", 193)
        put("headSha", "0b2ddce3a1b2c3d4e5f60718293a4b5c6d7e8f90")
    }
    // How the plugin words it while it waits.
    private val display = buildJsonObject {
        put("title", "Waiting for required checks on PR #193")
        put("short", "PR #193 checks")
        putJsonArray("details") { add("0b2ddce") }
    }

    private fun wakeup(condition: JsonObject? = null, wakeAt: Long = 1_800_000) =
        wakeupFixture(
            "wake",
            "first",
            "Merger après la CI",
            1800,
            0,
            wakeAt,
            condition = condition,
            display = display.takeIf { condition != null },
        )

    private var id = 0L

    private fun event(type: String, payload: JsonObject, text: String = "") =
        (++id).let {
            ChatEvent(
                id = it,
                createdAt = it * 60_000,
                type = type,
                text = text,
                payload =
                    when {
                        type.endsWith("wait_ready") -> waitResultFixture(payload)
                        type.endsWith("wakeup") && payload["observation"] is JsonObject ->
                            JsonObject(
                                payload +
                                    ("observation" to
                                        waitResultFixture(
                                            payload.getValue("observation").jsonObject
                                        ))
                            )
                        else -> payload
                    },
            )
        }

    private fun ChatWakeup.json() = wireJson.encodeToJsonElement(this).jsonObject

    @Test
    fun `moving a wait preserves timing and interruptions in the regrouped calls`() {
        fun command(id: String, started: Boolean) =
            event(
                if (started) "item.started" else "item.completed",
                buildJsonObject {
                    putJsonObject("item") {
                        put("id", id)
                        put("type", "command_execution")
                        put("command", "echo $id")
                        put("status", if (started) "in_progress" else "completed")
                    }
                },
            )
        val events =
            listOf(
                command("a", false),
                event("chat.wait", wakeup().json()),
                command("b", true),
                command("b", false),
                command("c", true),
                event("status", buildJsonObject {}, "cancelled").copy(timeline = true),
            )
        val entries = TimelineKeys().stabilize("chat", timelineEntries(events, chat = true))
        val row = entries.single { it.key.startsWith("activity:") }
        val calls = ActivityPresentationCache().present(row)
        assertEquals(listOf("echo a", "echo b", "echo c"), calls.map { it.command })
        assertEquals(60000L, calls[1].durationMs)
        assertEquals("Arrêté", calls[2].state)
    }

    private fun toolCall(
        tool: String,
        server: String,
        error: Boolean = false,
        arguments: JsonElement? = null,
    ) =
        event(
            "item.completed",
            buildJsonObject {
                putJsonObject("item") {
                    put("id", "tool-$id")
                    put("type", "mcp_tool_call")
                    put("tool", tool)
                    put("server", server)
                    put("status", "completed")
                    if (error) putJsonObject("error") { put("message", "Pending user input") }
                    if (arguments != null) put("arguments", arguments)
                }
            },
        )

    @Test
    fun `time reached completes a timer without an external timeout warning`() {
        val result = buildJsonObject {
            put("state", "completed")
            put("type", "time")
            put("wakeAt", 1000)
        }
        assertEquals(WaitOutcome(WaitTone.NEUTRAL, "Échéance atteinte", ""), waitOutcome(result))
        assertEquals("Heure prévue", observedTarget(result))
    }

    @Test
    fun `names what the conversation waits for and counts down to it`() {
        assertEquals(
            WaitTarget(
                WaitKind.CONDITION,
                "Waiting for required checks on PR #193",
                "PR #193 checks",
                listOf("0b2ddce"),
            ),
            waitTarget(wakeup(checks)),
        )
        // A plugin that gives no wording, or an unexpected one, still reads as a condition.
        assertEquals(
            WaitTarget(WaitKind.CONDITION, "Attente d’une condition", "Condition", emptyList()),
            waitTarget(wakeup(checks).withWaitProgress(display = null)),
        )
        assertThrows(kotlinx.serialization.SerializationException::class.java) {
            wireJson.decodeFromString<build.cairn.contracts.WaitDisplay>(
                """{"title":3,"details":"abc"}"""
            )
        }
        val task = buildJsonObject {
            put("type", "task_finished")
            put("chatId", "chat")
        }
        assertEquals(WaitKind.TASK, waitTarget(wakeup(task)).kind)
        assertTrue(waitTarget(wakeup()).short.startsWith("Reprise à "))
        // Seen only in a run's history, a wait reads as what was scheduled.
        assertTrue(recordedTitle(wakeup()).startsWith("Reprise programmée à "))
        assertEquals("Attente programmée · PR #193 checks", recordedTitle(wakeup(checks)))
        // The plugin's words survive the wakeup's round trip through events.
        assertEquals(
            "PR #193 checks",
            wireJson.decodeFromJsonElement<ChatWakeup>(wakeup(checks).json()).let {
                waitTarget(it).short
            },
        )
        assertEquals("45 s", timeLeft(45_000))
        assertEquals("2 min", timeLeft(61_000))
        assertEquals("1 h 05", timeLeft(65 * 60_000L))
        assertEquals("dans 20 min", waitCountdown(wakeup(), 600_000))
        assertEquals("20 min max", waitCountdown(wakeup(checks), 600_000))
        assertEquals("Reprise imminente", waitCountdown(wakeup(), 2_000_000))
    }

    @Test
    fun `says how the wait ended`() {
        // The plugin's own words come first.
        assertEquals(
            WaitOutcome(WaitTone.ERROR, "Required checks failed", "lint"),
            waitOutcome(
                buildJsonObject {
                    put("state", "completed")
                    put("type", "github_pr_checks")
                    put("pluginId", "github")
                    put("conclusion", "failure")
                    putJsonObject("display") {
                        put("tone", "error")
                        put("title", "Required checks failed")
                        put("detail", "lint")
                    }
                }
            ),
        )
        assertEquals(
            WaitOutcome(WaitTone.NEUTRAL, "PR #193 was merged", ""),
            waitOutcome(
                buildJsonObject {
                    put("state", "closed")
                    put("pluginId", "github")
                    putJsonObject("display") {
                        put("tone", "sparkly")
                        put("title", "PR #193 was merged")
                    }
                }
            ),
        )
        assertEquals(WaitTone.NEUTRAL, waitOutcome(null).tone)
        // Generic outcomes, without plugin words.
        assertEquals(
            WaitOutcome(WaitTone.WARNING, "Échéance atteinte sans résultat", ""),
            waitOutcome(buildJsonObject { put("state", "timed_out") }),
        )
        assertEquals(
            WaitOutcome(WaitTone.WARNING, "Résultat indisponible", "No access"),
            waitOutcome(
                buildJsonObject {
                    put("state", "unavailable")
                    put("message", "No access")
                }
            ),
        )
        assertEquals(
            WaitOutcome(WaitTone.ERROR, "La tâche a échoué", ""),
            waitOutcome(
                buildJsonObject {
                    put("state", "completed")
                    put("type", "task_finished")
                    put("status", "failed")
                }
            ),
        )
        // Otherwise its conclusion, when it has one.
        fun concluded(conclusion: String) =
            waitOutcome(
                buildJsonObject {
                    put("state", "completed")
                    put("type", "github_workflow")
                    put("pluginId", "github")
                    put("conclusion", conclusion)
                }
            )
        assertEquals(WaitOutcome(WaitTone.OK, "Réussi", ""), concluded("success"))
        assertEquals(WaitOutcome(WaitTone.ERROR, "Failure", ""), concluded("failure"))
        assertEquals(
            WaitOutcome(WaitTone.ERROR, "Startup failure", ""),
            concluded("startup_failure"),
        )
        assertEquals(
            WaitOutcome(WaitTone.WARNING, "Action required", ""),
            concluded("action_required"),
        )
        assertEquals(
            WaitOutcome(WaitTone.NEUTRAL, "Attente terminée", ""),
            waitOutcome(
                buildJsonObject {
                    put("state", "superseded")
                    put("pluginId", "github")
                }
            ),
        )
    }

    @Test
    fun `mission waits keep one live card without a conversation pause`() {
        val scheduled = wakeup().copy(messageId = null)
        val observation = buildJsonObject {
            put("state", "completed")
            put("type", "time")
        }
        val entries =
            fixtureEntries(
                listOf(
                    event("run.wait", scheduled.json()),
                    event(
                        "run.wakeup",
                        JsonObject(scheduled.json() + ("observation" to observation)),
                    ),
                )
            )
        assertEquals(1, entries.count { it.wait != null })
        assertEquals(observation, entries.single().wait?.observation)
        assertTrue(entries.single().wait?.resumedAt != null)
        val state =
            waitProgress(ActivityWait(scheduled), LiveWait(scheduled, false, canPause = false))
        assertTrue(state.pending)
        assertFalse(state.pausable)
        assertTrue(
            ConversationExecution(
                    chatId = "mission",
                    status = "waiting",
                )
                .active
        )
    }

    @Test
    fun resumedDisplaysReplaceRegistrationLinks() {
        val workflow = buildJsonObject {
            put("type", "github_workflow")
            put("pluginId", "github")
            put("runId", 42)
        }
        val original =
            build.cairn.contracts.WaitDisplay(
                title = "Actions",
                short = "Actions",
                details = listOf("fixture/repo", "PR #7"),
            )
        val scheduled = wakeup(workflow).copy(display = original)
        val resumed = scheduled.copy(display = original.copy(details = listOf("fixture/repo")))
        val other = buildJsonObject {
            put("type", "build_ready")
            put("pluginId", "build")
        }
        val buildLabel = original.copy(title = "Build", short = "Build", details = listOf("Linux"))
        val group =
            wakeup(
                    buildJsonObject {
                        put("type", "group")
                        put("mode", "any")
                        put("conditions", JsonArray(listOf(workflow, other)))
                    }
                )
                .copy(
                    id = "group",
                    members =
                        listOf(
                            build.cairn.contracts.WaitMemberProgress(),
                            build.cairn.contracts.WaitMemberProgress(display = buildLabel),
                        ),
                )
        val polled =
            group.copy(
                members =
                    listOf(
                        build.cairn.contracts.WaitMemberProgress(display = original),
                        build.cairn.contracts.WaitMemberProgress(),
                    )
            )
        val entries =
            fixtureEntries(
                listOf(
                    event("chat.wait", scheduled.json()),
                    event("chat.wakeup", resumed.json()),
                    event("chat.wait", group.json()),
                    event("chat.wakeup", polled.json()),
                ),
                chat = true,
            )
        val waits = entries.mapNotNull { it.wait?.wakeup }
        assertEquals(listOf("Linux"), waitMembers(waits[1])[1].details)
        assertEquals(
            listOf("Actions #42"),
            githubWaitLinks(workflow, waits[0].display!!.details, null).map { it.label },
        )
        assertEquals(
            listOf("PR #7", "Actions #42"),
            waitMembers(waits[1])[0].links.map { it.label },
        )
    }

    @Test
    fun `folds the wait tool and its events into one card that ends with the resumption`() {
        val scheduled = wakeup(checks)
        val observation = buildJsonObject {
            put("state", "completed")
            put("type", "github_pr_checks")
            put("conclusion", "success")
        }
        val entries =
            fixtureEntries(
                listOf(
                    toolCall("wait_for", "cairn_workspace"),
                    event("chat.wait", scheduled.json()),
                    event("chat.wait_ready", observation),
                    event(
                        "chat.wakeup",
                        JsonObject(scheduled.json() + ("observation" to observation)),
                    ),
                ),
                chat = true,
            )
        assertEquals(listOf("wait:wake"), entries.map { it.key })
        assertEquals(
            ActivityWait(scheduled, observation, observed = true, resumedAt = 240_000),
            entries.single().wait,
        )
    }

    @Test
    fun `places a scheduled wait at the end of its turn, after what the agent did once it called`() {
        val scheduled = wakeup(checks)
        fun message(text: String) =
            event(
                "item.completed",
                buildJsonObject {
                    putJsonObject("item") {
                        put("id", "message-$id")
                        put("type", "agent_message")
                        put("text", text)
                    }
                },
            )
        fun shape(entries: List<TimelineEntry>) = entries.map {
            when {
                it.wait != null -> "wait"
                it.message -> it.card!!.messageText()
                else -> "activity"
            }
        }
        val turn =
            listOf(
                event("turn.started", buildJsonObject {}),
                message("J’ai poussé le correctif."),
                toolCall("wait_for", "cairn_workspace"),
                event("chat.wait", scheduled.json()),
                event(
                    "item.completed",
                    buildJsonObject {
                        putJsonObject("item") {
                            put("id", "reasoning-$id")
                            put("type", "reasoning")
                            put("text", "Résumer")
                        }
                    },
                ),
                message("La CI tourne ; je reprends à la fin."),
            )
        // While the turn streams, the card stays last.
        assertEquals(
            listOf(
                "J’ai poussé le correctif.",
                "activity",
                "La CI tourne ; je reprends à la fin.",
                "wait",
            ),
            shape(fixtureEntries(turn, chat = true)),
        )
        val ended =
            fixtureEntries(
                turn +
                    event("turn.completed", buildJsonObject {}) +
                    event("chat.user", buildJsonObject { put("text", "Merci") }, "Merci"),
                chat = true,
            )
        assertEquals(
            listOf(
                "J’ai poussé le correctif.",
                "activity",
                "La CI tourne ; je reprends à la fin.",
                "wait",
                "Merci",
            ),
            shape(ended),
        )
        assertEquals("cancelled", ended[3].wait?.ended)
        // A wait the agent replaced stays where the later call replaced it.
        val replaced =
            fixtureEntries(
                listOf(
                    event("chat.wait", scheduled.json()),
                    message("Un minuteur suffit."),
                    event("chat.sleep", scheduled.copy(id = "later", condition = null).json()),
                    message("Je patiente."),
                ),
                chat = true,
            )
        assertEquals(
            listOf("Un minuteur suffit.", "wait", "Je patiente.", "wait"),
            shape(replaced),
        )
        assertEquals("replaced", replaced[1].wait?.ended)
        // A result that was already available stays at its call, whatever its wording, and the
        // wait it replaced is placed before it.
        val ready = buildJsonObject {
            put("state", "completed")
            put("type", "task_finished")
            put("status", "succeeded")
            put("immediate", true)
        }
        val immediate =
            fixtureEntries(
                listOf(
                    event("turn.started", buildJsonObject {}),
                    event("chat.wait", scheduled.json()),
                    message("L’exécution est peut-être finie."),
                    event("chat.wait_ready", ready, "Résultat prêt"),
                    message("Elle est finie ; je merge."),
                ),
                chat = true,
            )
        assertEquals(
            listOf(
                "L’exécution est peut-être finie.",
                "wait",
                "wait",
                "Elle est finie ; je merge.",
            ),
            shape(immediate),
        )
        assertEquals(scheduled, immediate[1].wait?.wakeup)
        assertEquals("replaced", immediate[1].wait?.ended)
        assertEquals(null, immediate[2].wait?.wakeup)
        assertEquals(ready, immediate[2].wait?.observation)
    }

    @Test
    fun `paginated ready and resumption events share one card`() {
        val observation = buildJsonObject {
            put("state", "completed")
            put("type", "github_pr_checks")
            put("conclusion", "success")
        }
        val scheduled = wakeup(checks).withWaitProgress(observation = observation)
        val ready = event("chat.wait_ready", observation).copy(text = "Wait condition resolved")
        val entries =
            fixtureEntries(listOf(ready, event("chat.wakeup", scheduled.json())), chat = true)
        assertEquals(listOf("wait:wake"), entries.map { it.key })
        assertEquals(observation, entries.single().wait?.observation)
        assertNotNull(entries.single().wait?.resumedAt)
        val scheduleOnly = event("chat.wait", wakeup(checks).json())
        assertEquals(
            observation,
            fixtureEntries(listOf(scheduleOnly), chat = true, pendingWakeup = scheduled)
                .single()
                .wait
                ?.observation,
        )
        val pending = fixtureEntries(listOf(ready), chat = true, pendingWakeup = scheduled)
        assertEquals(listOf("wait:wake"), pending.map { it.key })
        assertEquals(observation, pending.single().wait?.observation)
        assertTrue(
            fixtureEntries(emptyList(), chat = true, pendingWakeup = scheduled)
                .single()
                .wait!!
                .finished
        )
    }

    @Test
    fun `ready and wakeup share a card when authorization changed the observation`() {
        val ready =
            event(
                "chat.wait_ready",
                buildJsonObject {
                    put("wakeupId", "wake")
                    put("state", "completed")
                    put("type", "github_pr_checks")
                    putJsonObject("pluginResult") { put("conclusion", "success") }
                },
            )
        val resumed =
            wakeup(checks)
                .withWaitProgress(observation = buildJsonObject { put("state", "unavailable") })
        val entries =
            fixtureEntries(listOf(ready, event("chat.wakeup", resumed.json())), chat = true)
        assertEquals(listOf("wait:wake"), entries.map { it.key })
        assertNotNull(entries.single().wait?.resumedAt)
    }

    @Test
    fun `an immediately completed replacement does not resolve the previous wait`() {
        val observation = buildJsonObject {
            put("immediate", true)
            put("state", "completed")
            put("type", "github_workflow")
            put("runId", 99)
            put("conclusion", "success")
        }
        val entries =
            fixtureEntries(
                listOf(
                    event("chat.wait", wakeup(checks).json()),
                    event("chat.wait_ready", observation)
                        .copy(text = "Wait condition already completed"),
                ),
                chat = true,
            )
        assertEquals(2, entries.size)
        assertEquals("replaced", entries[0].wait?.ended)
        assertNull(entries[0].wait?.observation)
        assertNull(entries[1].wait?.wakeup)
        assertEquals(observation, entries[1].wait?.observation)
    }

    @Test
    fun `older resolved waits do not complete a later pending replacement`() {
        val observation = buildJsonObject {
            put("state", "completed")
            put("type", "github_pr_checks")
            put("conclusion", "success")
        }
        val ready = event("chat.wait_ready", observation).copy(text = "Wait condition resolved")
        val later = wakeup(checks).copy(id = "later", createdAt = ready.createdAt + 1)
        val entries =
            fixtureEntries(
                    listOf(
                        ready,
                        event("chat.user", buildJsonObject { put("text", "Another task") }),
                        event("chat.wait", later.json()),
                    ),
                    chat = true,
                    pendingWakeup = later,
                )
                .filter { it.wait != null }
        assertEquals(2, entries.size)
        assertNull(entries[0].wait?.wakeup)
        assertEquals(observation, entries[0].wait?.observation)
        assertEquals("wait:later", entries[1].key)
        assertNull(entries[1].wait?.observation)
    }

    @Test
    fun `keeps a failed wait call among the tools and recognises every provider's name`() {
        val entries =
            fixtureEntries(
                listOf(
                    toolCall("mcp__cairn_workspace__sleep", "Claude Code"),
                    toolCall("cairn_workspace_sleep", "OpenCode"),
                    toolCall("sleep", "cairn_workspace", error = true),
                ),
                chat = true,
            )
        assertEquals(1, entries.size)
        assertNull(entries.single().wait)
        assertEquals(1, entries.single().events.size)
    }

    @Test
    fun `marks a wait a message cancelled, and an immediate result as its own card`() {
        val entries =
            fixtureEntries(
                listOf(
                    event("chat.sleep", wakeup().json()),
                    event(
                        "chat.user",
                        buildJsonObject {
                            put("messageId", "next")
                            put("text", "En fait, maintenant")
                        },
                    ),
                    event(
                        "chat.wait_ready",
                        buildJsonObject {
                            put("state", "completed")
                            put("type", "task_finished")
                            put("status", "succeeded")
                        },
                        IMMEDIATE_WAIT_RESULT,
                    ),
                ),
                chat = true,
            )
        assertEquals(listOf(false, true, false), entries.map { it.message })
        assertEquals("cancelled", entries[0].wait?.ended)
        assertNull(entries[2].wait?.wakeup)
        assertTrue(entries[2].wait!!.finished)
    }

    @Test
    fun `keeps an immediate result apart from the wait it replaced`() {
        val replaced =
            wakeup(
                buildJsonObject {
                    put("type", "task_finished")
                    put("chatId", "first")
                }
            )
        val immediate = buildJsonObject {
            put("immediate", true)
            put("state", "completed")
            put("type", "task_finished")
            put("status", "succeeded")
        }
        val entries =
            fixtureEntries(
                listOf(
                    event("chat.wait", replaced.json()),
                    event("chat.wait_ready", immediate, IMMEDIATE_WAIT_RESULT),
                ),
                chat = true,
            )
        assertEquals(
            listOf(
                ActivityWait(replaced, ended = "replaced"),
                ActivityWait(null, immediate, observed = true),
            ),
            entries.map { it.wait },
        )
        fun call(type: String, callId: String, reason: String) =
            event(
                type,
                buildJsonObject {
                    putJsonObject("item") {
                        put("id", callId)
                        put("type", "mcp_tool_call")
                        put("tool", "wait_for")
                        put("server", "cairn_workspace")
                        put("status", if (type == "item.started") "in_progress" else "completed")
                        putJsonObject("arguments") { put("reason", reason) }
                    }
                },
            )
        // Recorded with the result, the reason no longer depends on when the call is reported.
        fun ready(reason: String) =
            event(
                "chat.wait_ready",
                JsonObject(immediate + ("reason" to JsonPrimitive(reason))),
                IMMEDIATE_WAIT_RESULT,
            )
        val recorded =
            fixtureEntries(
                listOf(
                    ready("Premier"),
                    call("item.started", "c1", "Premier"),
                    ready("Second"),
                    call("item.started", "c2", "Second"),
                ),
                chat = true,
            )
        assertEquals(listOf("Premier", "Second"), recorded.mapNotNull { it.wait?.reason })
        // A resumption whose scheduling is unloaded keeps one card, even if it repeats.
        val resumed =
            fixtureEntries(
                listOf(
                    event("chat.wakeup", wakeup().json()),
                    event("chat.wakeup", wakeup().json()),
                ),
                chat = true,
            )
        assertEquals(listOf("wait:wake"), resumed.map { it.key })
    }

    @Test
    fun `says when an overdue or answered wait resumes and ignores a failed turn's wakeup`() {
        assertEquals("Reprise dans 20 min", waitStatus(wakeup(), 600_000))
        assertEquals("Résultat attendu · 20 min max", waitStatus(wakeup(checks), 600_000))
        assertEquals("Reprise imminente", waitStatus(wakeup(), 2_000_000))
        assertEquals(
            "Reprise imminente",
            waitStatus(
                wakeup(checks)
                    .withWaitProgress(observation = buildJsonObject { put("state", "completed") }),
                600_000,
            ),
        )
        val waiting =
            Chat(
                id = "chat",
                status = "succeeded",
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = "succeeded",
                    ),
                wakeup = wakeup(),
            )
        assertEquals(wakeup(), liveWakeup(waiting))
        assertNull(
            liveWakeup(
                waiting.copy(
                    execution =
                        ConversationExecution(
                            chatId = "chat",
                            status = "failed",
                        )
                )
            )
        )
        assertNull(liveWakeup(waiting.copy(lifecycle = "deleted")))
        // A turn stopped to resume its wait keeps it until the continuation starts.
        val cancelled =
            waiting.copy(execution = ConversationExecution(chatId = "chat", status = "cancelled"))
        fun stopping(wakeupId: String) =
            build.cairn.contracts.ChatWaitResume(
                idleSince = 0,
                requestedAt = 1,
                state = "stopping",
                wakeupId = wakeupId,
            )
        assertEquals(wakeup(), liveWakeup(cancelled.copy(waitResume = stopping("wake"))))
        assertNull(liveWakeup(cancelled.copy(waitResume = stopping("other"))))
    }

    @Test
    fun `cancels the wait of a run that ends failed, not of a retried turn, and lists answered waits first`() {
        val retried =
            fixtureEntries(
                listOf(
                    event("chat.sleep", wakeup().json()),
                    event(
                        "turn.failed",
                        buildJsonObject {
                            putJsonObject("error") { put("message", "Provider unavailable") }
                        },
                    ),
                ),
                chat = true,
            )
        assertNull(retried.first().wait?.ended)
        val failed =
            fixtureEntries(
                listOf(
                    event("chat.sleep", wakeup().json()),
                    event("status", buildJsonObject {}, "failed"),
                ),
                chat = true,
            )
        assertEquals("cancelled", failed.first().wait?.ended)
        val done =
            ConversationExecution(
                chatId = "chat",
                status = "succeeded",
            )
        val answered =
            wakeup(checks, 9000)
                .withWaitProgress(observation = buildJsonObject { put("state", "completed") })
        val feed =
            buildFeed(
                listOf(
                    Chat(
                        id = "sooner",
                        status = "succeeded",
                        execution = done,
                        wakeup = wakeup(wakeAt = 5000),
                    ),
                    Chat(
                        id = "answered",
                        status = "succeeded",
                        execution = done,
                        wakeup = answered,
                    ),
                )
            )
        assertEquals(listOf("chat:answered", "chat:sooner"), feed.waiting.map { it.key })
        assertEquals("2 reprises prévues", feedSummary(feed))
    }

    @Test
    fun `trusts the live wakeup over the history and keeps a paused or answered wait pausable`() {
        val pending = wakeup()
        val live = LiveWait(pending, false)
        // Whatever the history says, the live wakeup is authoritative: the conversation still
        // waits.
        val retried = waitProgress(ActivityWait(pending, ended = "cancelled"), live)
        assertTrue(retried.current && retried.pending && retried.pausable)
        assertFalse(retried.cancelled)
        // A stop leaves no event: the live state alone says it is over.
        val stopped = waitProgress(ActivityWait(pending), LiveWait(null, false))
        assertTrue(stopped.cancelled)
        assertFalse(stopped.pending || stopped.pausable)
        val paused = waitProgress(ActivityWait(pending), LiveWait(pending, true))
        assertTrue(paused.paused)
        assertFalse(paused.pending || paused.pausable)
        val result = buildJsonObject { put("state", "completed") }
        val answered =
            waitProgress(
                ActivityWait(pending),
                LiveWait(pending.withWaitProgress(observation = result), false),
            )
        assertTrue(answered.finished && answered.pausable)
        assertFalse(answered.pending)
        assertEquals(result, answered.observation)
        val replaced =
            waitProgress(
                ActivityWait(pending, ended = "replaced"),
                LiveWait(pending.copy(id = "next"), false),
            )
        assertTrue(replaced.replaced)
        assertFalse(replaced.cancelled)
        // Without live state, as in a run's history, only the history speaks.
        assertTrue(waitProgress(ActivityWait(pending, ended = "cancelled"), null).cancelled)
        assertEquals(
            "PR #193 checks",
            observedTarget(
                buildJsonObject {
                    put("type", "github_pr_checks")
                    put("pluginId", "github")
                    putJsonObject("display") {
                        put("title", "Checks passed")
                        put("short", "PR #193 checks")
                    }
                }
            ),
        )
        assertEquals(
            "Une condition",
            observedTarget(
                buildJsonObject {
                    put("type", "github_pr_checks")
                    put("prNumber", 193)
                }
            ),
        )
        assertEquals(
            "Tâche déléguée",
            observedTarget(buildJsonObject { put("type", "task_finished") }),
        )
        assertEquals("", observedTarget(buildJsonObject { put("state", "timed_out") }))
        assertEquals("≤ 10 min", waitLeft(600_000, condition = true, resolved = false, now = 0))
        assertEquals("< 1 min", waitLeft(45_000, condition = false, resolved = false, now = 0))
        assertEquals("< 1 min", waitLeft(45_000, condition = true, resolved = false, now = 0))
        // Until the turn that scheduled it ends, the conversation is not paused from the card.
        val running = waitProgress(ActivityWait(pending), live.copy(settled = false))
        assertTrue(running.pending)
        assertFalse(running.pausable)
        assertEquals("bientôt", waitLeft(600_000, condition = false, resolved = true, now = 0))
        assertEquals(
            "bientôt",
            waitLeft(600_000, condition = false, resolved = false, now = 700_000),
        )
    }

    @Test
    fun `lists waiting conversations apart, soonest first, unless paused`() {
        val done =
            ConversationExecution(
                chatId = "chat",
                status = "succeeded",
            )
        val feed =
            buildFeed(
                listOf(
                    Chat(
                        id = "later",
                        status = "succeeded",
                        execution = done,
                        updatedAt = 3,
                        unread = true,
                        finishedAt = 1,
                        wakeup = wakeup(checks, 9000),
                    ),
                    Chat(
                        id = "sooner",
                        status = "succeeded",
                        execution = done,
                        updatedAt = 2,
                        wakeup = wakeup(wakeAt = 5000),
                    ),
                    Chat(
                        id = "paused",
                        status = "succeeded",
                        execution = done,
                        paused = true,
                        wakeup = wakeup(),
                    ),
                )
            )
        assertEquals(listOf("chat:sooner", "chat:later"), feed.waiting.map { it.key })
        assertTrue(feed.forYou.isEmpty())
        assertEquals("PR #193 checks", feed.waiting[1].subtitle)
        assertTrue(feed.waiting[1].condition)
        assertEquals(listOf("chat:paused"), feed.recent.map { it.key })
        assertEquals(listOf("chat:sooner", "chat:later", "chat:paused"), feed.keys())
    }

    private val delegatedChatId = "11111111-2222-4333-8444-555555555555"
    private val taskCondition = buildJsonObject {
        put("type", "task_finished")
        put("chatId", delegatedChatId)
    }
    private val failedTask = buildJsonObject {
        put("state", "completed")
        put("type", "task_finished")
        put("chatId", delegatedChatId)
        put("status", "failed")
    }
    private val passedChecks = buildJsonObject {
        put("state", "completed")
        put("type", "github_pr_checks")
        put("pluginId", "github")
        putJsonObject("display") {
            put("tone", "ok")
            put("title", "Required checks passed")
            put("detail", "")
        }
    }

    private fun group(mode: String) = buildJsonObject {
        put("type", "group")
        put("mode", mode)
        putJsonArray("conditions") {
            add(taskCondition)
            add(checks)
        }
    }

    private fun groupWakeup(mode: String, vararg members: JsonObject) =
        wakeup(group(mode)).withWaitProgress(display = null, members = JsonArray(members.toList()))

    private fun groupResult(state: String, mode: String, vararg results: JsonElement) =
        buildJsonObject {
            put("state", state)
            put("type", "group")
            put("mode", mode)
            putJsonArray("members") {
                results.forEach { result ->
                    addJsonObject {
                        put("condition", checks)
                        put("result", result)
                    }
                }
            }
        }

    @Test
    fun `a group is named by its size and how many results arrived`() {
        val pending =
            groupWakeup(
                "all",
                buildJsonObject { put("observation", failedTask) },
                buildJsonObject {
                    put("display", display)
                    put("nextCheckAt", 30_000)
                },
            )
        assertEquals(
            WaitTarget(WaitKind.GROUP, "Attente de 2 résultats", "1 sur 2 résultats", emptyList()),
            waitTarget(pending),
        )
        assertEquals(
            "2 résultats",
            waitTarget(groupWakeup("all", JsonObject(emptyMap()), JsonObject(emptyMap()))).short,
        )
        val any = waitTarget(groupWakeup("any", JsonObject(emptyMap()), JsonObject(emptyMap())))
        assertEquals("Attente du premier de 2 résultats", any.title)
        assertEquals("Premier de 2 résultats", any.short)
    }

    @Test
    fun `each grouped condition shows its own progress`() {
        val members =
            waitMembers(
                groupWakeup(
                    "all",
                    buildJsonObject { put("observation", failedTask) },
                    buildJsonObject {
                        put("display", display)
                        put("nextCheckAt", 30_000)
                        put("lastError", "Temporarily unavailable")
                    },
                )
            )
        assertEquals(
            listOf(
                WaitMember(
                    WaitKind.TASK,
                    "Tâche déléguée",
                    listOf("11111111"),
                    WaitOutcome(WaitTone.ERROR, "La tâche a échoué", ""),
                    chatId = delegatedChatId,
                ),
                WaitMember(
                    WaitKind.CONDITION,
                    "PR #193 checks",
                    listOf("0b2ddce"),
                    nextCheckAt = 30_000,
                    lastError = "Temporarily unavailable",
                ),
            ),
            members,
        )
        // Without its plugin's words, a condition reads as its type.
        assertEquals("Github pr checks", waitMembers(groupWakeup("all"))[1].title)
        // The final result names the conditions even without a wakeup.
        val result = groupResult("completed", "all", failedTask, passedChecks)
        assertEquals(
            listOf("La tâche a échoué", "Required checks passed"),
            waitMembers(null, result).map { it.outcome?.title },
        )
        assertEquals("2 résultats", observedTarget(result))
    }

    @Test
    fun `a group sums up by its most serious result and never assumes missing ones`() {
        assertEquals(
            WaitOutcome(WaitTone.ERROR, "Les 2 résultats sont arrivés", "1 en échec · 1 réussis"),
            waitOutcome(groupResult("completed", "all", failedTask, passedChecks)),
        )
        assertEquals(
            WaitOutcome(WaitTone.OK, "Les 2 résultats sont arrivés", ""),
            waitOutcome(groupResult("completed", "all", passedChecks, passedChecks)),
        )
        assertEquals(
            WaitOutcome(WaitTone.OK, "Premier résultat · Required checks passed", ""),
            waitOutcome(groupResult("completed", "any", JsonNull, passedChecks)),
        )
        assertEquals(
            WaitOutcome(WaitTone.WARNING, "Échéance atteinte", "1 sur 2 résultats"),
            waitOutcome(groupResult("timed_out", "all", passedChecks, JsonNull)),
        )
        assertEquals(
            WaitOutcome(WaitTone.WARNING, "Échéance atteinte", "Aucun résultat"),
            waitOutcome(groupResult("timed_out", "any", JsonNull, JsonNull)),
        )
    }

    @Test
    fun `delegated tasks retain their identity and failure outcome in a group`() {
        val first = buildJsonObject {
            put("type", "task_finished")
            put("chatId", "a11ce123-task")
        }
        val second = buildJsonObject {
            put("type", "task_finished")
            put("chatId", "b11ce123-task")
        }
        val failed = buildJsonObject {
            put("state", "completed")
            put("type", "task_finished")
            put("status", "failed")
            put("error", "Review failed")
        }
        val group = buildJsonObject {
            put("type", "group")
            put("mode", "all")
            put("conditions", JsonArray(listOf(first, second)))
        }
        val members =
            waitMembers(
                wakeup(group)
                    .withWaitProgress(
                        members =
                            JsonArray(
                                listOf(
                                    buildJsonObject { put("observation", failed) },
                                    JsonObject(emptyMap()),
                                )
                            )
                    )
            )
        assertEquals(listOf("a11ce123-task", "b11ce123-task"), members.map { it.chatId })
        assertEquals(listOf("a11ce123"), members.first().details)
        assertEquals(WaitKind.TASK, members.first().kind)
        assertEquals(
            WaitOutcome(WaitTone.ERROR, "La tâche a échoué", "Review failed"),
            members.first().outcome,
        )
        assertEquals(
            WaitTone.ERROR,
            waitOutcome(groupResult("completed", "all", failed, passedChecks)).tone,
        )
    }
}
