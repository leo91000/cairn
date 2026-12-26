package build.cairn.app.ui

import build.cairn.contracts.HookRuleTrial
import build.cairn.contracts.HookRuleTrialAction
import build.cairn.contracts.HookRuleTriggeringEvent
import build.cairn.contracts.TryHookRuleOutput
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RuleTrialTest {
    private val names = FlowNames({ if (it == MAIN) "Main agent" else "un agent" }, null)

    private fun action(
        kind: String,
        input: JsonElement,
        agentId: String? = null,
        tool: String? = null,
    ) =
        HookRuleTrialAction(
            nodeId = "step",
            label = "",
            kind = kind,
            input = input,
            agentId = agentId,
            tool = tool,
        )

    private fun trial(
        outcome: String,
        vararg actions: HookRuleTrialAction,
        continues: Boolean = false,
    ) =
        HookRuleTrial(
            source = "recent",
            event = HookRuleTriggeringEvent(hook = "message", payload = null, receivedAt = 1),
            outcome = outcome,
            actions = actions.toList(),
            continues = continues,
        )

    private val start =
        action("startAgent", buildJsonObject { put("prompt", "Aide Alice") }, agentId = MAIN)
    private val send =
        action(
            "callTool",
            buildJsonObject {
                put("channel", "support")
                put("count", 2)
            },
            tool = "send_message",
        )

    @Test
    fun `each action is told with the words it would use`() {
        assertEquals(
            "Démarrer une conversation avec Main agent" to "Aide Alice",
            trialAction(start, names),
        )
        assertEquals(
            "Send message avec Plugin" to "channel : support\ncount : 2",
            trialAction(send, names),
        )
        assertEquals(
            "Attendre 1 heure",
            trialAction(action("wait", JsonPrimitive(3600)), names).first,
        )
        assertEquals("oui", trialAction(action("storeValue", JsonPrimitive("oui")), names).second)
        assertNull(trialAction(action("cancelConversation", buildJsonObject {}), names).second)
    }

    @Test
    fun `an event says what it would lead to`() {
        assertEquals(
            "Send message avec Plugin, puis Démarrer une conversation avec Main agent",
            trialOutcome(trial("acts", send, start), names),
        )
        assertEquals(
            "Send message avec Plugin, puis selon le résultat",
            trialOutcome(trial("acts", send, continues = true), names),
        )
        assertEquals("Elle ne ferait rien", trialOutcome(trial("nothing"), names))
        assertEquals("", trialRest(trial("acts", send)))
        assertEquals(
            "La suite dépend du résultat réel.",
            trialRest(trial("acts", send, continues = true)),
        )
        // What the trial does not know is not nothing.
        val unknown = trial("unknown", continues = true)
        assertTrue(trialOutcome(unknown, names).startsWith("Cela dépend"))
        assertTrue(trialRest(unknown).contains("une conversation"))
        val long = trial("acts", *Array(50) { send }, continues = true)
        assertFalse(trialOutcome(long, names).contains("selon le résultat"))
        assertEquals("Seules ses 50 premières actions sont montrées.", trialRest(long))
        assertEquals("Elle échouerait", trialOutcome(trial("failed"), names))
    }

    @Test
    fun `an answer says how many events were tried or why there are none`() {
        fun answer(count: Int, withheld: Long = 0, truncated: Boolean = false) =
            TryHookRuleOutput(
                trials = List(count) { trial("nothing") },
                withheld = withheld,
                truncated = truncated,
            )
        assertEquals("2 événements essayés", trialSummary(answer(2), "plugin"))
        assertEquals("1 date essayée", trialSummary(answer(1), "clock"))
        assertEquals("Aucun événement essayé", trialSummary(answer(0, withheld = 1), "plugin"))
        assertTrue(trialSummary(answer(0), "plugin").contains("n’a été gardé"))
        assertTrue(trialSummary(answer(0), "cairn").contains("une règle du même créateur"))
        assertEquals("Cette programmation n’a plus de date.", trialSummary(answer(0), "clock"))
        assertEquals("Aucune date essayée", trialSummary(answer(0, truncated = true), "clock"))
    }

    @Test
    fun `an event is named by its most telling words`() {
        assertEquals(
            "Corrige l’en-tête",
            eventWords(
                buildJsonObject {
                    put("repository", "acme/site")
                    put("title", " Corrige  l’en-tête ")
                }
            ),
        )
        assertEquals("acme/site", eventWords(buildJsonObject { put("repository", "acme/site") }))
        assertEquals("", eventWords(buildJsonObject { put("number", 3) }))
        assertEquals("", eventWords(null))
    }

    private companion object {
        const val MAIN = "00000000-0000-4000-8000-000000000001"
    }
}
