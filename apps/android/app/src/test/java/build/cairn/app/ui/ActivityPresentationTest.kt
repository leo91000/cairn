package build.cairn.app.ui

import build.cairn.app.data.*
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class ActivityPresentationTest {
    @Test
    fun `a completed command reports its duration without inventing a start in the source`() {
        val item = buildJsonObject {
            put("type", "command_execution")
            put("command", "pnpm check")
            put("status", "completed")
            put("duration_ms", 12000)
        }
        val event =
            ChatEvent(
                id = 1,
                createdAt = 20000,
                type = "item.completed",
                text = "",
                payload = buildJsonObject { put("item", item) },
            )
        assertEquals(12000L, presentActivity(event).durationMs)
        assertEquals(3000L, presentActivity(event, 17000L).durationMs)
        assertEquals(item, presentActivity(event).item)
    }

    @Test
    fun `event-shaped diagnostic JSON remains process output`() {
        for (text in
            listOf(
                "{\"type\":\"diagnostic\",\"message\":\"disk full\",\"code\":\"ENOSPC\"}\n",
                "{\"item\":{\"type\":\"agent_message\",\"text\":\"native diagnostic\",\"id\":\"x\"}}\n",
                "{\"item\":{\"type\":\"command_execution\",\"command\":\"native diagnostic\",\"exit_code\":1}}\n",
            )) {
            val presentation =
                presentActivity(
                    ChatEvent(
                        id = 1,
                        createdAt = 1,
                        type = "diagnostic",
                        text = text,
                    )
                )

            assertEquals(ActivityKind.NOTICE, presentation.kind)
            assertEquals("Diagnostic de l’agent", presentation.title)
            assertTrue(presentation.verbatim)
            assertEquals(text, presentation.output)
            assertEquals(text, presentation.raw)
            assertNull(presentation.data)
        }
    }

    @Test
    fun `shared corpus preserves activity and distinguishes immediate results`() {
        val raw =
            java.io.File(requireNotNull(System.getProperty("cairn.activityCorpus"))).readText()
        val corpus = wireJson.parseToJsonElement(raw).jsonArray
        assertEquals(17, corpus.size)
        val original =
            corpus.take(15).mapIndexed { index, value ->
                val data = value.jsonObject
                ChatEvent(
                    id = index.toLong() + 1,
                    createdAt = index.toLong(),
                    type = data.string("type"),
                    text = "",
                    payload = kotlinx.serialization.json.JsonObject(data),
                )
            }
        val replay = fixtureEntries(original)
        assertEquals(3, replay.count { it.message })
        assertEquals(1, replay.count { it.plan != null })
        val kinds =
            replay
                .filter { !it.message && it.plan == null }
                .flatMap { it.events }
                .map { presentActivity(it).kind }
        assertEquals(
            listOf(
                ActivityKind.SEARCH,
                ActivityKind.SEARCH,
                ActivityKind.READ,
                ActivityKind.READ,
                ActivityKind.BROWSE,
                ActivityKind.COMMAND,
                ActivityKind.FILES,
                ActivityKind.COMMAND,
                ActivityKind.TOOL,
            ),
            kinds,
        )

        val immediate = listOf(true, false)
        val condition = buildJsonObject {
            put("type", "task_finished")
            put("chatId", "dependency")
        }
        val wakeup =
            wakeupFixture("wake", "message", "Pending", 60, 0, 60_000, condition = condition)
        val scheduled =
            ChatEvent(
                id = 1,
                createdAt = 1,
                type = "chat.wait",
                text = "",
                payload =
                    kotlinx.serialization.json.JsonObject(
                        wireJson.encodeToJsonElement(wakeup).jsonObject
                    ),
            )
        corpus.drop(15).forEachIndexed { index, value ->
            val data = value.jsonObject
            val ready =
                ChatEvent(
                    id = 2,
                    createdAt = 2,
                    type = data.string("type"),
                    text = data.string("text"),
                    payload =
                        (data["payload"] as? JsonObject)?.let {
                            kotlinx.serialization.json.JsonObject(it)
                        },
                )
            val waits = fixtureEntries(listOf(scheduled, ready), chat = true).mapNotNull { it.wait }
            assertEquals("case $index", if (immediate[index]) 2 else 1, waits.size)
            assertEquals(if (immediate[index]) "replaced" else null, waits.first().ended)
            val result = waits.last()
            assertEquals(if (immediate[index]) null else "wake", result.wakeup?.id)
            assertEquals("completed", result.observation.string("state"))
            assertEquals("run_finished", result.observation.string("type"))
            assertEquals("succeeded", result.observation.string("status"))
            if (immediate[index]) assertEquals("Review finished", result.reason)
        }
    }

    @Test
    fun `the technical source is the recorded JSON or the event text`() {
        val recorded = tool("pnpm test")
        assertEquals(
            activityJson.encodeToString(JsonObject(checkNotNull(recorded.payload))),
            presentActivity(recorded).raw,
        )
        assertEquals("Plain output", presentActivity(event("output", "Plain output")).raw)
    }

    private fun event(type: String, text: String) =
        ChatEvent(
            id = 1,
            createdAt = 1000,
            type = type,
            text = text,
        )

    private fun tool(command: String, code: Int = 0) =
        ChatEvent(
            id = 1,
            createdAt = 1000,
            type = "item.completed",
            text = "",
            payload =
                kotlinx.serialization.json.JsonObject(
                    mapOf(
                        "item" to
                            buildJsonObject {
                                put("type", "command_execution")
                                put("command", command)
                                put("exit_code", code)
                            }
                    )
                ),
        )

    @Test
    fun `background waits are labelled in the activity log`() {
        fun waiting(vararg descriptions: String) =
            presentNotice(
                TimelineNotice(
                    code = "backgroundTasks",
                    prominent = false,
                    state = "info",
                    tasks = descriptions.toList(),
                )
            )
        val waiting = waiting("Build", "Watch CI")
        assertEquals(ActivityKind.NOTICE, waiting.kind)
        assertEquals("En attente de tâches en arrière-plan", waiting.title)
        assertEquals("Build · Watch CI", waiting.subtitle)
        assertEquals("", waiting.output)
        val finished = waiting()
        assertEquals("Tâches en arrière-plan terminées", finished.title)
        assertEquals("", finished.subtitle)
        assertEquals("", finished.output)
    }

    @Test
    fun `session cards have human summaries and no JSON body`() {
        fun notice(code: String) = TimelineNotice(code = code, prominent = false, state = "done")
        val done = presentNotice(notice("turnCompleted"))
        assertEquals("Travail terminé", done.title)
        assertEquals("", done.output)
        assertEquals(
            "Exécution réussie",
            presentNotice(notice("runStatus").copy(status = "succeeded")).title,
        )
        val account =
            presentNotice(
                notice("accountSelected")
                    .copy(
                        account = build.cairn.contracts.AccountNotice("Codex", "Compte principal")
                    )
            )
        assertEquals("Compte Codex sélectionné", account.title)
        assertEquals("Compte principal", account.subtitle)
    }

    @Test
    fun `an environment keep shows its end time, its reason and how it ended`() {
        fun keep(value: build.cairn.contracts.EnvironmentKeepNotice) =
            presentNotice(
                TimelineNotice(
                    code = "environmentKeep",
                    prominent = true,
                    state = "info",
                    environmentKeep = value,
                )
            )
        val until = System.currentTimeMillis() + 3_600_000
        val kept =
            keep(
                build.cairn.contracts.EnvironmentKeepNotice(
                    until = until,
                    reason = "Postgres pour la suite",
                )
            )
        assertEquals("Environnement maintenu jusqu’à ${upcomingStamp(until)}", kept.title)
        assertEquals("Postgres pour la suite", kept.subtitle)
        assertEquals(
            "Maintien de l’environnement arrêté",
            keep(build.cairn.contracts.EnvironmentKeepNotice(ended = "person")).title,
        )
        assertEquals(
            "Maintien de l’environnement expiré",
            keep(build.cairn.contracts.EnvironmentKeepNotice(ended = "expired")).title,
        )
        assertEquals(
            "L’agent a arrêté le maintien de son environnement",
            keep(build.cairn.contracts.EnvironmentKeepNotice(ended = "agent")).title,
        )
    }

    @Test
    fun `quoted file reads are identified but compound shells stay commands`() {
        assertEquals(listOf("docs/my file.md"), commandView("cat 'docs/my file.md'").paths)
        assertEquals(ActivityKind.READ, commandView("bash -lc 'sed -n 1,40p README.md'").kind)
        assertEquals(ActivityKind.COMMAND, commandView("cat README.md && rm old.txt").kind)
        assertEquals(ActivityKind.COMMAND, commandView("cat \$(pwd)/README.md").kind)
        assertEquals(ActivityKind.BROWSE, commandView("rg --files").kind)
    }

    @Test
    fun `normal search outcomes are separate from failing compound commands`() {
        assertFalse(presentActivity(tool("rg needle .", 1)).failed)
        assertEquals("Aucune correspondance", presentActivity(tool("rg needle .", 1)).state)
        assertTrue(presentActivity(tool("rg needle . && build", 1)).failed)
        assertTrue(presentActivity(tool("cargo test", 1)).failed)
    }

    @Test
    fun `MCP result error is reflected on the card`() {
        val item = buildJsonObject {
            put("type", "mcp_tool_call")
            put("tool", "github__checks")
            put("result", buildJsonObject { put("isError", true) })
        }
        val p =
            presentActivity(
                ChatEvent(
                    id = 1,
                    createdAt = 1000,
                    type = "item.completed",
                    text = "",
                    payload = kotlinx.serialization.json.JsonObject(mapOf("item" to item)),
                )
            )
        assertTrue(p.failed)
        assertEquals(ActivityKind.TOOL, p.kind)
    }

    @Test
    fun `JSON embedded in text or a fence becomes a structured result`() {
        val parts =
            resultParts(
                "Results:\n{\"jobs\":[{\"name\":\"build\",\"conclusion\":\"success\"}]}\nDone"
            )
        assertEquals(1, parts.filterIsInstance<ResultPart.Data>().size)
        assertTrue(resultParts("```json\n[1,2]\n```").single() is ResultPart.Data)
        assertTrue(resultParts("[1](https://example.com)").single() is ResultPart.Text)
        assertTrue(resultParts("`{\"a\":1}`").single() is ResultPart.Text)
    }

    @Test
    fun `truncated JSON never presents a complete nested fragment`() {
        assertTrue(
            resultParts("{\"outer\":{\"ok\":true},\"tail\":").single() is ResultPart.Incomplete
        )
        assertTrue(resultParts("```json\n{\"outer\":").single() is ResultPart.Incomplete)
    }
}
