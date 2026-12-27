package build.cairn.app.system

import build.cairn.app.data.Chat
import build.cairn.app.data.ChatMessage
import build.cairn.app.data.ChatQuestion
import build.cairn.app.data.ConversationExecution
import build.cairn.app.data.LiveSnapshot
import build.cairn.app.data.LiveState
import build.cairn.app.data.TaskOutcome
import build.cairn.app.ui.wakeTime
import build.cairn.contracts.ChatExecution
import build.cairn.contracts.ChatWakeup
import build.cairn.contracts.CodingAgentSwitch
import build.cairn.contracts.WaitCondition
import org.junit.Assert.*
import org.junit.Test

class FollowingTest {
    private fun wakeup(wakeAt: Long, condition: WaitCondition? = null) =
        ChatWakeup(
            id = "wakeup",
            reason = "Attente",
            seconds = 60,
            createdAt = 0,
            wakeAt = wakeAt,
            messageId = null,
            condition = condition,
        )

    private fun live(
        status: String,
        chat: Chat = Chat(id = "chat", agentName = "Marius", title = "Site"),
        synced: Boolean = true,
        httpStatus: Int? = null,
        outcome: TaskOutcome? = null,
        turnStartedAt: Long? = null,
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
                        turnStartedAt = turnStartedAt,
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
        // Timed from this turn, not from the conversation's first one.
        assertEquals(7L, (following(live("running", turnStartedAt = 7)) as Following.Working).since)
        assertEquals(7L, (following(live("queued", turnStartedAt = 7)) as Following.Working).since)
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
    fun `a turn moving to another coding agent has not ended`() {
        val moving =
            Chat(
                id = "chat",
                agentName = "Marius",
                title = "Site",
                codingAgentSwitch =
                    CodingAgentSwitch(provider = "claude", error = null, automatic = true),
            )
        assertEquals(
            Following.Working("Marius · Site", "Changement d’assistant", "", null),
            following(live("cancelled", chat = moving)),
        )
        assertTrue(followable(moving))
        assertFalse(followable(moving.copy(codingAgentSwitch = null)))
    }

    @Test
    fun `a message still to be sent keeps it going unless the queue is paused`() {
        fun chat(
            paused: Boolean,
            questionId: String? = null,
            error: String? = null,
            createdAt: Long = 0,
        ) =
            Chat(
                id = "chat",
                agentName = "Marius",
                title = "Site",
                paused = paused,
                error = error,
                messages =
                    listOf(
                        ChatMessage(
                            id = "message",
                            text = "Et le pied de page",
                            questionId = questionId,
                            createdAt = createdAt,
                        )
                    ),
            )
        assertEquals(
            Following.Working("Marius · Site", "En attente", "", null),
            following(live("succeeded", chat = chat(paused = false))),
        )
        assertTrue(following(live("succeeded", chat = chat(paused = true))) is Following.Ended)
        // A failed turn returns what was written before it ended, at 9.
        val earlier = chat(paused = false, createdAt = 8)
        assertTrue(following(live("failed", chat = earlier)) is Following.Ended)
        val later = chat(paused = false, createdAt = 10)
        assertTrue(following(live("failed", chat = later)) is Following.Working)
        // An answer starts the next turn all the same, unless one just failed.
        val answered = chat(paused = true, questionId = "question")
        assertTrue(following(live("succeeded", chat = answered)) is Following.Working)
        assertTrue(following(live("failed", chat = answered)) is Following.Ended)
        val held = answered.copy(answersHeld = true)
        assertTrue(following(live("succeeded", chat = held)) is Following.Ended)
        val refused = chat(paused = true, questionId = "question", error = "Indisponible")
        assertTrue(following(live("succeeded", chat = refused)) is Following.Ended)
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
        // It resumes by itself, paused or not.
        val waiting =
            Chat(
                id = "chat",
                execution = ConversationExecution(chatId = "chat", status = "succeeded"),
                wakeup = wakeup(wakeAt = 60_000),
            )
        assertNull(turnEnd(waiting))
    }

    @Test
    fun `a scheduled wait says when it is over, without a count that would freeze`() {
        val soon = System.currentTimeMillis() + 3_600_000
        fun shown(wakeup: ChatWakeup) =
            following(live("succeeded", Chat(id = "chat", agentName = "Marius", wakeup = wakeup)))
        assertEquals(
            Following.Working("Marius", "Reprise prévue à ${wakeTime(soon)}", "", null),
            shown(wakeup(soon)),
        )
        assertEquals(
            Following.Working("Marius", "Résultat attendu avant ${wakeTime(soon)}", "", null),
            shown(wakeup(soon, WaitCondition.B("job"))),
        )
        assertEquals(
            Following.Working("Marius", "Reprise imminente", "", null),
            shown(wakeup(1)),
        )
    }

    @Test
    fun `a blocked turn ends even with a scheduled wait`() {
        val chat = Chat(id = "chat", wakeup = wakeup(System.currentTimeMillis() + 3_600_000))
        val end = following(live("succeeded", chat, outcome = TaskOutcome("blocked")))
        assertEquals(TurnEnd.BLOCKED, turnEnd((end as Following.Ended).chat))
    }

    @Test
    fun `only the question a turn stops on stands for its end`() {
        fun stopped(
            askedAt: Long?,
            status: String = "pending",
            turnStartedAt: Long? = null,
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
                            turnStartedAt = turnStartedAt,
                        ),
                )
            )
        assertTrue(stopped(199_000))
        assertFalse(stopped(100_000))
        assertFalse(stopped(null))
        assertFalse(stopped(199_000, status = "answered"))
        // Asked during this turn, then by the one before it.
        assertTrue(stopped(199_000, turnStartedAt = 198_000))
        assertFalse(stopped(199_000, turnStartedAt = 199_500))
    }

    @Test
    fun `a turn or a wait can be followed, a compaction cannot`() {
        fun chat(status: String, operation: String? = null, wakeup: ChatWakeup? = null) =
            Chat(
                id = "chat",
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = status,
                        chatExecution = ChatExecution(messageId = "message", operation = operation),
                    ),
                wakeup = wakeup,
            )
        assertTrue(followable(chat("running")))
        assertTrue(followable(chat("queued")))
        assertTrue(followable(chat("succeeded", wakeup = wakeup(60_000))))
        assertFalse(followable(chat("succeeded")))
        val blocked = chat("succeeded", wakeup = wakeup(60_000))
        val outcome = blocked.execution?.copy(outcome = TaskOutcome("blocked"))
        assertFalse("it already ended", followable(blocked.copy(execution = outcome)))
        assertFalse(followable(chat("running", operation = "compact")))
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
