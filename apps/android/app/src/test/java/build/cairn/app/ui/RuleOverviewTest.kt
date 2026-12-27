package build.cairn.app.ui

import build.cairn.app.data.*
import build.cairn.contracts.HookRuleRun
import java.time.LocalDate
import java.time.ZoneId
import java.util.UUID
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class RuleOverviewTest {
    private val names = FlowNames({ if (it == "reviewer") "Relecteur" else "Agent" }, null)

    private fun definition(json: String) =
        wireJson
            .parseToJsonElement(json)
            .jsonObject
            .patch("executionAgentId" to JsonPrimitive("reviewer"))

    private fun steps(json: String) = flowSteps(definition("""{"steps":[$json]}"""), names)

    private fun title(condition: String) =
        steps("""{"type":"if","id":"if","condition":$condition,"then":[]}""").first().title

    @Test
    fun conditionsTellBothSidesAndWhatNoLongerDependsOnThem() {
        val wait = { id: String, seconds: Int ->
            """{"type":"action","id":"$id","action":{"type":"wait","seconds":{"type":"literal","value":$seconds}}}"""
        }
        val flow =
            steps(
                """{"type":"if","id":"check","condition":{"type":"not","condition":{"type":"ruleConversationWorking"}},
                "then":[{"type":"action","id":"start","action":{"type":"startAgent","agentId":"reviewer","prompt":{"type":"literal","value":"Lis-la"},"unlessRuleWorking":true}}],
                "otherwise":[${wait("pause", 7200)}]},${wait("after", 60)},${wait("last", 90)}"""
            )
        assertEquals(
            listOf(
                Triple("Aucune conversation de la règle ne travaille encore", 0, null),
                Triple(
                    "Démarrer une conversation, sauf si une de la règle travaille encore",
                    1,
                    "Alors",
                ),
                Triple("2 heures", 1, "Sinon"),
                Triple("1 minute", 0, "Ensuite"),
                Triple("90 secondes", 0, null),
            ),
            flow.map { Triple(it.title, it.depth, it.branch) },
        )
        assertEquals("« Lis-la »", flow[1].detail)
        assertEquals("Avec Relecteur", flow[1].label)
        assertNull(flow[0].detail)
    }

    @Test
    fun conditionsKeepTheirLogic() {
        val either = """{"type":"formula","expression":"a == 1 || b == 2"}"""
        val draft = """{"type":"formula","expression":"payload.draft == false"}"""
        assertEquals("a == 1 || b == 2", title(either))
        assertEquals(
            "(a == 1 || b == 2) et payload.draft == false",
            title("""{"type":"all","conditions":[$either,$draft]}"""),
        )
        assertEquals(
            "payload.draft == false et (a == 1 || b == 2)",
            title("""{"type":"all","conditions":[$draft,{"type":"any","conditions":[$either]}]}"""),
        )
        assertEquals(
            "Pas (a == 1 || b == 2)",
            title("""{"type":"not","condition":$either}"""),
        )
        assertEquals(
            "payload.title est présent",
            title(
                """{"type":"compare","operator":"present","left":{"type":"formula","expression":"payload.title"}}"""
            ),
        )
    }

    @Test
    fun javaScriptSaysWhatItMayDo() {
        fun kinds(code: String) =
            flowSteps(
                    definition(
                            """{"handler":{"tools":[{"instanceId":"mail","tool":"send_reply"}]}}"""
                        )
                        .patch("code" to JsonPrimitive(code)),
                    names,
                )
                .map { it.kind }
        val code = FlowKind.Code
        val agent = FlowKind.Agent
        val tool = FlowKind.Tool
        assertEquals(listOf(code, agent), kinds("await cairn.startAgent({ prompt: 'Go' })"))
        assertEquals(
            listOf(code, agent, tool),
            kinds("const { startAgent, callTool } = cairn\nawait startAgent({})"),
        )
        assertEquals(listOf(code, agent, tool), kinds("await cairn[payload.action]()"))
        assertEquals(
            listOf(code, agent, tool),
            kinds("const api = cairn\nawait api[payload.action]()"),
        )
        assertEquals(
            listOf(code, agent, tool),
            kinds("const api = cairn\nawait api?.[payload.action]()"),
        )
        assertEquals(
            listOf(code),
            kinds("const api = cairn\nawait api.storeValue('x', payload.items[0])"),
        )
        assertEquals(
            listOf(code),
            kinds(
                "// await cairn.startAgent({})\n/* cairn.callTool() */\nawait cairn.storeValue('a', 1)"
            ),
        )
        assertEquals(
            listOf(code, agent),
            kinds("const url = 'https://example.test'; await cairn.startAgent({ prompt: url })"),
        )
    }

    private val rule = UUID.randomUUID().toString()

    private fun run(
        at: String,
        zone: ZoneId,
        status: String = "completed",
        skipped: Boolean = false,
    ): HookRuleRun {
        val created = java.time.LocalDateTime.parse(at).atZone(zone).toInstant().toEpochMilli()
        return HookRuleRun(
            createdAt = created,
            finishedAt = created + 120_000,
            id = UUID.randomUUID().toString(),
            ruleId = rule,
            skipped = skipped,
            status = status,
        )
    }

    @Test
    fun daysCountRunsAndLeaveSkippedLaunchesOut() {
        // Clocks move forward at midnight there on 24 April 2026.
        val zone = ZoneId.of("Africa/Cairo")
        val runs =
            listOf(
                run("2026-04-23T23:59", zone),
                run("2026-04-24T01:05", zone, "failed"),
                run("2026-04-25T00:05", zone),
                run("2026-04-25T01:05", zone, skipped = true),
            )
        val days = ruleDays(runs, LocalDate.of(2026, 4, 25), zone, 4)
        assertEquals(listOf(0, 1, 1, 1), days.map { it.total })
        assertEquals(listOf(0, 0, 1, 0), days.map { it.failed })
        assertEquals(
            "3 exécutions · 1 en échec · 2 min en moyenne · 1 lancement ignoré",
            ruleRunsSummary(runs),
        )
        assertEquals("Aucune exécution · 1 lancement ignoré", ruleRunsSummary(runs.takeLast(1)))
    }

    @Test
    fun aLimitThatIsNotANumberStaysInTheDraftAndBlocksIt() {
        val draft =
            RuleHandlerDraft(
                "Règle",
                "agent",
                """{"type":"clock","cron":"0 9 * * *","timezone":"UTC"}""",
                """{"limits":{"triggeringsPerHour":60,"conversationsPerHour":5},"handler":{"tools":[]}}""",
                "",
            )
        assertNull(incompleteSettings(draft))
        val settings = wireJson.parseToJsonElement(draft.options).jsonObject
        val typed =
            draft.with(
                settings,
                "limits" to
                    settings
                        .obj("limits")
                        .orEmpty()
                        .patch("triggeringsPerHour" to JsonPrimitive("")),
            )
        assertTrue(incompleteSettings(typed)!!.contains("nombres entiers"))
        assertTrue(incompleteSettings(draft.copy(agent = ""))!!.contains("agent d’exécution"))
        // The other settings stay as they were written.
        assertEquals(
            settings["handler"],
            wireJson.parseToJsonElement(typed.options).jsonObject["handler"],
        )
    }
}
