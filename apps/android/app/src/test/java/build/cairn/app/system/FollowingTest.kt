package build.cairn.app.system

import build.cairn.app.data.Chat
import build.cairn.app.data.ChatQuestion
import build.cairn.app.data.ConversationExecution
import build.cairn.app.data.LiveSnapshot
import build.cairn.app.data.LiveState
import build.cairn.app.data.TaskOutcome
import org.junit.Assert.*
import org.junit.Test

class FollowingTest {
    private fun live(
        status: String,
        chat: Chat = Chat(id = "chat", agentName = "Marius", title = "Site"),
        synced: Boolean = true,
        httpStatus: Int? = null,
        outcome: TaskOutcome? = null,
    ) =
        LiveSnapshot(
            LiveState(
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = status,
                        startedAt = 5,
                        finishedAt = 9,
                        outcome = outcome,
                    ),
                chat = chat,
            ),
            synced = synced,
            httpStatus = httpStatus,
        )

    @Test
    fun `a working agent is shown with its step and start`() {
        assertEquals(
            Following.Working("Marius · Site", "Marius réfléchit", "", 5),
            following(live("running")),
        )
        assertEquals("En attente", (following(live("queued")) as Following.Working).text)
    }

    @Test
    fun `nothing changes until the stream confirms the conversation`() {
        assertNull(following(live("succeeded", synced = false)))
        assertNull(following(live("running", synced = false, httpStatus = 503)))
    }

    @Test
    fun `it ends with the turn, or with the access to it`() {
        assertTrue(following(live("succeeded")) is Following.Ended)
        assertTrue(following(live("cancelled")) is Following.Ended)
        assertEquals(Following.Lost, following(live("running", httpStatus = 403)))
        assertEquals(
            Following.Lost,
            following(live("running", chat = Chat(id = "chat", lifecycle = "deleted"))),
        )
    }

    @Test
    fun `a turn the person stopped has no end to tell`() {
        fun end(status: String, outcome: TaskOutcome? = null) =
            turnEnd((following(live(status, outcome = outcome)) as Following.Ended).chat)
        assertEquals(TurnEnd.FINISHED, end("succeeded"))
        assertEquals(TurnEnd.BLOCKED, end("succeeded", TaskOutcome("blocked")))
        assertEquals(TurnEnd.FAILED, end("failed"))
        assertEquals(TurnEnd.FAILED, end("interrupted"))
        assertNull(end("cancelled"))
    }

    @Test
    fun `only the question a turn stops on stands for its end`() {
        fun stopped(
            askedAt: Long?,
            status: String = "pending",
            earlier: Set<String> = emptySet(),
        ) =
            stoppedOnQuestion(
                Chat(
                    id = "chat",
                    questions =
                        listOf(
                            ChatQuestion(
                                id = "a".repeat(64),
                                chatId = "chat",
                                blocking = false,
                                fields = emptyList(),
                                status = status,
                                createdAt = askedAt,
                            )
                        ),
                    execution =
                        ConversationExecution(
                            chatId = "chat",
                            status = "succeeded",
                            finishedAt = 200_000,
                        ),
                ),
                earlier,
            )
        assertTrue(stopped(199_000))
        assertFalse(stopped(100_000))
        assertFalse(stopped(null))
        assertFalse(stopped(199_000, status = "answered"))
        assertFalse(stopped(199_000, earlier = setOf("a".repeat(64))))
    }

    @Test
    fun `a preview reads as plain text and stays short`() {
        assertEquals(
            "Titre\n• un lien\nFin",
            plainPreview("# Titre\n\n- un [lien](https://example.test)\n```\ncode\n```\n**Fin**"),
        )
        assertEquals(401, plainPreview("a".repeat(900)).length)
    }
}
