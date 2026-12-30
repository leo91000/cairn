package build.cairn.app.ui

import build.cairn.app.data.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private const val WAITING_CHAT_ID = "00000000-0000-4000-8000-00000000c001"

class ConnectionsPresentationTest {
    private fun account(
        id: String,
        provider: String = "claude",
        state: String = "ready",
        status: String = "ready",
        enabled: Boolean = true,
    ) =
        Account(
            id = id,
            name = id,
            provider = provider,
            state = state,
            status = status,
            enabled = enabled,
            stale = false,
        )

    @Test
    fun acpRemovalWarnsThatPinnedConversationsCannotResumeAndOffersPausing() {
        val warning = accountRemovalMessage(account("work", ACP))
        assertTrue(warning.contains("ne pourront plus reprendre"))
        assertTrue(warning.contains("Utiliser pour les nouvelles exécutions"))
        assertTrue("autres comptes" !in warning)
        assertTrue(accountRemovalMessage(account("work", "opencode")).contains("autres comptes"))
    }

    @Test
    fun `only coding agents in use wait for an account, once each`() {
        val paused = account("paused", "codex", status = "paused", enabled = false)
        val expired = account("expired", "claude", state = "error", status = "reconnect")
        val view =
            AccountsView(
                accounts = listOf(paused, expired),
                required = listOf("codex", "claude", "opencode", "antigravity"),
            )
        val waiting = waitingProviders(view, setOf("codex", "claude", "opencode"))
        // The expired account already asks to be signed in, and no agent runs on Antigravity.
        assertEquals(setOf("codex", "opencode"), waiting.keys)
        assertEquals("paused", waiting["codex"]?.id)
        assertNull(waiting["opencode"])
        assertTrue(waitingProviders(null, setOf("codex")).isEmpty())
    }

    @Test
    fun `a conversation waiting on another coding agent than its agent's own is told`() {
        fun chat(status: String, required: String?) =
            Chat(id = WAITING_CHAT_ID, status = status, accountRequired = required)
        val awaited =
            awaitedProviders(
                listOf(
                    chat("queued", "claude"),
                    chat("running", null),
                    chat("succeeded", "opencode"),
                )
            )
        assertEquals(setOf("claude"), awaited)
        val view = AccountsView(accounts = emptyList(), required = listOf("claude", "opencode"))
        assertEquals(setOf("claude"), waitingProviders(view, setOf("codex") + awaited).keys)
    }

    @Test
    fun `an account moves past its neighbour, over the ones the list hides`() {
        val ids = listOf("a", "hidden", "b", "c")
        assertEquals(listOf("b", "a", "hidden", "c"), reordered(ids, "b", "a"))
        assertEquals(listOf("hidden", "b", "a", "c"), reordered(ids, "a", "b"))
        assertEquals(ids, reordered(ids, "gone", "a"))
        assertEquals(ids, reordered(ids, "a", "gone"))
    }

    @Test
    fun `the route keeps the chosen kind and falls back on everything`() {
        assertEquals("connections?kind=Accounts", connectionsRoute(ConnectionKind.Accounts))
        assertEquals(ConnectionKind.Mcp, ConnectionKind.of("mcp"))
        assertEquals(ConnectionKind.All, ConnectionKind.of(null))
        assertEquals(ConnectionKind.All, ConnectionKind.of("unknown"))
    }

    @Test
    fun `an account row says what is left only when it is known`() {
        assertEquals("Usage pas encore connu", accountSummary(account("a", "codex")))
        assertEquals(
            "64 % restants · 2 en cours",
            accountSummary(
                account("a", "codex")
                    .copy(remainingPercent = 64.0, activeChatIds = listOf("x", "y"))
            ),
        )
        assertEquals(
            "64 % restants (périmé)",
            accountSummary(account("a", "codex").copy(remainingPercent = 64.0, stale = true)),
        )
        val signedOut =
            accountSummary(
                account("a", state = "error", status = "reconnect").copy(remainingPercent = 64.0)
            )
        assertTrue(signedOut, "64" !in signedOut)
    }

    @Test
    fun `a plugin row says what connecting takes in words, never in codes`() {
        val badge = PluginBadge("À configurer", PluginTone.MUTED)
        fun line(effort: String?, requests: Int = 0) =
            pluginSummary(PluginSummary(badge, "Version 1.2.0", requests, effort))
        assertEquals("À configurer · Coller un jeton", line("token"))
        assertEquals("À configurer · Votre propre app", line("app"))
        assertEquals("À configurer · Se connecter", line("signin"))
        assertEquals("À configurer · Version 1.2.0", line(null))
        assertEquals("2 demandes d’accès", line("token", requests = 2))
    }

    @Test
    fun `the space counts connections only once every kind was read`() {
        val none = PluginCatalog(emptyList(), emptyList(), emptyList())
        assertNull(connectionsSummary(null, none, emptyList()))
        assertNull(connectionsSummary(emptyList(), null, emptyList()))
        assertNull(connectionsSummary(emptyList(), none, null))
        assertEquals("Aucune connexion", connectionsSummary(emptyList(), none, emptyList()))
        assertEquals(
            "2 comptes IA · 1 MCP",
            connectionsSummary(
                listOf(account("a"), account("b")),
                none,
                listOf(
                    Mcp(
                        id = "m",
                        name = "Linear",
                        checkedAt = null,
                        enabledTools = null,
                        signedIn = false,
                    )
                ),
            ),
        )
    }
}
