package build.cairn.app.ui

import build.cairn.app.data.Chat
import org.junit.Assert.*
import org.junit.Test

class AgentStatusTest {
    private val now = 1_700_000_000_000

    private fun chat(id: String, status: String, change: (Chat) -> Chat = { it }) =
        change(Chat(id = id, title = "Sujet $id", status = status, updatedAt = now))

    private fun status(vararg chats: Chat) = agentStatus(buildFeed(chats.toList(), now = now), now)

    @Test
    fun aQuestionComesBeforeTheWorkUnderWay() {
        val asked = chat("1", "succeeded") { it.copy(pendingQuestions = 1) }
        val status = checkNotNull(status(asked, chat("2", "running")))
        assertEquals("Vous pose une question", status.text)
        assertTrue(status.busy)
        assertTrue(status.working)
    }

    @Test
    fun workNamesItsConversationAndCountsTheOthers() {
        assertEquals("Sujet 1", status(chat("1", "running"))?.text)
        // The conversation that runs speaks for those still queued.
        val several = checkNotNull(status(chat("1", "queued"), chat("2", "running")))
        assertEquals("Sujet 2 · 2 en cours", several.text)
        assertEquals(false, status(chat("1", "queued"))?.working)
    }

    @Test
    fun aFailureDoesNotKeepTheAgentAtWork() {
        val status = checkNotNull(status(chat("1", "failed")))
        assertEquals(AgentStatusKind.FAILED, status.kind)
        assertFalse(status.busy)
    }

    @Test
    fun anAccountToReconnectDoesNotHideTheWorkUnderWay() {
        val blocked = chat("1", "running") { it.copy(accountRequired = "claude") }
        val status = checkNotNull(status(blocked, chat("2", "running")))
        assertEquals("Compte à reconnecter", status.text)
        assertTrue(status.busy)
        assertFalse(checkNotNull(status(blocked)).busy)
    }

    @Test
    fun aQuotaWaitLeavesTheAgentAvailable() {
        val waiting = chat("1", "queued") { it.copy(accountWaitReason = "Usage exhausted.") }
        val status = checkNotNull(status(waiting))
        assertEquals(AgentStatusKind.WAITING, status.kind)
        assertFalse(status.busy)
    }

    @Test fun anAgentWithoutConversationSaysNothing() = assertNull(status())
}
