package build.cairn.app.ui

import build.cairn.app.data.*
import build.cairn.contracts.ChatFallback
import org.junit.Assert.*
import org.junit.Test

class ChatFallbackTest {
    private fun left(
        provider: String = "codex",
        model: String = "",
        reason: String = "usage",
        speed: String = "",
    ) =
        ChatFallback(
            at = 1,
            provider = provider,
            model = model,
            reasoning = "high",
            speed = speed,
            reason = reason,
        )

    private val claude = ChosenModel("claude", "opus")

    @Test
    fun `the notice names the model at work and why it left the first one`() {
        val models = listOf(CodingAgentModel(model = "gpt-6-sol", displayName = "GPT-6 Sol"))
        fun reason(fallback: ChatFallback) = chatFallbackNotice(fallback, claude, models).reason

        assertEquals("Suite sur Claude Code", chatFallbackNotice(left(), claude).title)
        assertEquals("Codex", chatFallbackNotice(left(), claude).first)
        assertEquals("Codex a atteint sa limite d’utilisation.", reason(left()))
        assertEquals(
            "Aucun compte Codex n’était connecté et actif.",
            reason(left(reason = "account")),
        )
        assertEquals(
            "Aucun compte Codex ne proposait GPT-6 Sol.",
            reason(left(model = "gpt-6-sol", reason = "model")),
        )
        assertEquals(
            "Aucun compte Codex ne proposait son modèle.",
            reason(left(reason = "model")),
        )

        // One coding agent on both sides is told by its models.
        val same =
            chatFallbackNotice(
                left(model = "gpt-6-sol"),
                ChosenModel("codex", "gpt-6-luna"),
                models,
            )
        assertEquals("Suite sur gpt-6-luna", same.title)
        assertEquals("GPT-6 Sol", same.first)
        assertEquals("GPT-6 Sol a atteint sa limite d’utilisation.", same.reason)
    }

    @Test
    fun `the next message returns once the first model is chosen`() {
        val sol = left(model = "gpt-6-sol")
        assertFalse(returnsToFirstModel(sol, claude, ChosenModel("claude", "")))
        assertTrue(returnsToFirstModel(sol, claude, ChosenModel("codex", "gpt-6-sol")))
        assertFalse(returnsToFirstModel(sol, claude, ChosenModel("codex", "gpt-6-luna")))
        assertTrue(returnsToFirstModel(sol, claude, ChosenModel("codex", "")))
        // With one coding agent, no choice stays on the fallback.
        val luna = ChosenModel("codex", "gpt-6-luna")
        assertFalse(returnsToFirstModel(sol, luna, ChosenModel("codex", "")))
        assertTrue(returnsToFirstModel(sol, luna, ChosenModel("codex", "gpt-6-sol")))

        // What was chosen for the first model before the move goes with it.
        assertTrue(leftWithFirstModel(sol, ChosenModel("codex", "gpt-6-sol")))
        assertTrue(leftWithFirstModel(sol, ChosenModel("codex", "")))
        assertFalse(leftWithFirstModel(sol, luna))
        assertFalse(leftWithFirstModel(sol, ChosenModel("claude", "")))

        assertEquals(STANDARD_SPEED, firstModelSpeed(sol))
        assertEquals("priority", firstModelSpeed(left(speed = "priority")))
        assertEquals("", firstModelSpeed(left(provider = "claude")))
    }

    @Test
    fun `a new fallback starts on a coding agent the agent can run`() {
        val catalogs = mapOf("antigravity" to ModelCatalog(connected = true))
        assertEquals("antigravity", suggestedFallback("codex", catalogs, yolo = true))
        assertEquals("claude", suggestedFallback("codex", catalogs, yolo = false))
    }

    @Test
    fun `a wait says when the fallback is not available either`() {
        val second = "The fallback, Claude Code, is not available either:"
        val queued =
            ConversationExecution(
                chatId = "chat",
                status = "queued",
                accountWaitReason =
                    "Waiting for a Codex account with available usage. $second usage limit reached.",
            )
        assertEquals(
            "Le modèle de secours, Claude Code, n’est pas disponible non plus : limite d’utilisation atteinte.",
            chatQuota(queued, emptyList())!!.fallback,
        )
        assertNull(
            chatQuota(
                    queued.copy(
                        accountWaitReason = "Waiting for a Codex account with available usage."
                    ),
                    emptyList(),
                )!!
                .fallback
        )
        assertEquals(
            "Connectez ou réactivez un compte Codex dans Connexions. Le modèle de secours, Claude Code, n’est pas disponible non plus : aucun compte connecté et actif. Votre message est conservé et sera envoyé ensuite.",
            chatWaitNotice(
                    queued.copy(
                        accountRequired = "codex",
                        accountWaitReason =
                            "Reconnect Codex. $second no account signed in and active.",
                    )
                )!!
                .message,
        )
        assertEquals(
            "No enabled Codex account supports model x. Le modèle de secours, Claude Code, n’est pas disponible non plus : aucun compte n’est encore prêt.",
            chatWaitNotice(
                    queued.copy(
                        accountWaitReason =
                            "No enabled Codex account supports model x. $second no account ready yet."
                    )
                )!!
                .message,
        )
        assertEquals(
            "Le modèle de secours, Claude Code, n’est pas disponible non plus : aucun compte ne propose ce modèle.",
            fallbackUnavailable("$second no account offers this model."),
        )
    }
}
