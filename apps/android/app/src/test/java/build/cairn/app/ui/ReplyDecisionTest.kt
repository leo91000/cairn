package build.cairn.app.ui

import build.cairn.app.data.Chat
import build.cairn.app.data.ChatWakeup
import build.cairn.contracts.ConversationExecution
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ReplyDecisionTest {
    @Test
    fun destinationAndRoutingFollowLiveConversation() {
        val chat = Chat(id = "chat", title = "Build", agentName = "Test", provider = "codex")
        assertEquals("Build · Test · codex", chat.replyDestination())
        assertTrue(chat.replyRoute().contains("lance un tour"))
        val running =
            chat.copy(execution = ConversationExecution(chatId = chat.id, status = "running"))
        assertTrue(running.replyRoute().contains("Oriente"))
        val waiting =
            running.copy(
                wakeup =
                    ChatWakeup(
                        id = "wait",
                        createdAt = 1,
                        seconds = 10,
                        wakeAt = 10001,
                        messageId = "m",
                        reason = "build",
                    )
            )
        assertTrue(waiting.replyRoute().contains("remplace"))
        assertTrue(waiting.copy(paused = true).replyRoute().contains("reprise"))
        assertTrue(waiting.copy(paused = true).replyRoute().contains("remplace"))
        val stopped =
            chat.copy(
                paused = true,
                execution = ConversationExecution(chatId = chat.id, status = "cancelled"),
            )
        assertTrue(stopped.replyRoute(resumesOnSend(stopped, 0)).contains("relance"))
        assertTrue(stopped.replyRoute(resumesOnSend(stopped, 1)).contains("reprise"))
    }
}
