package build.cairn.app.ui

import build.cairn.app.data.Chat
import build.cairn.app.data.ChatEvent
import build.cairn.app.data.ChatWakeup
import build.cairn.app.data.ConversationExecution
import build.cairn.app.data.wireJson
import build.cairn.contracts.ChatGoal
import build.cairn.contracts.CodingAgentSwitch
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class GoalTest {
    private val wakeup =
        ChatWakeup(
            id = "goal:1",
            messageId = "first",
            reason = "Continue the goal",
            seconds = 1,
            createdAt = 5,
            wakeAt = 5,
        )

    private fun chat(
        status: String = "active",
        paused: Boolean = false,
        execution: String = "succeeded",
        wakeup: ChatWakeup? = null,
    ) =
        Chat(
            id = "chat",
            title = "Release",
            agentId = "agent",
            lifecycle = "active",
            status = execution,
            paused = paused,
            execution = ConversationExecution(chatId = "chat", status = execution),
            wakeup = wakeup,
            goal =
                ChatGoal(
                    createdAt = 1,
                    maxTurns = 50,
                    objective = "Ship it",
                    status = status,
                    turns = 1,
                    updatedAt = 1,
                ),
        )

    private fun planned(status: String) =
        chat()
            .copy(
                execution =
                    ConversationExecution(
                        chatId = "chat",
                        status = status,
                        chatExecution =
                            build.cairn.contracts.ChatExecution(
                                attachments = emptyList(),
                                messageId = "plan",
                                recovery = false,
                                text = "Plan it",
                                plan = true,
                            ),
                    )
            )

    @Test
    fun readsAnObjectiveAnActionOrAnOrdinaryMessage() {
        assertEquals(
            GoalCommand.Set("Ship it\nwith tests"),
            goalCommand(" /goal Ship it\nwith tests "),
        )
        assertEquals(GoalCommand.Set(""), goalCommand("/goal"))
        assertEquals(GoalCommand.Update("pause"), goalCommand("/GOAL Pause"))
        assertEquals(
            GoalCommand.Set("resume the migration"),
            goalCommand("/goal resume the migration"),
        )
        for (text in listOf("/goals are nice", "Use /goal here", "goal")) assertNull(
            goalCommand(text)
        )
    }

    @Test
    fun explainsWhatCannotBeSent() {
        assertNull(goalProblem(GoalCommand.Update("pause"), hasGoal = true, plan = true))
        assertNotNull(goalProblem(GoalCommand.Update("pause"), hasGoal = false, plan = false))
        assertNotNull(goalProblem(GoalCommand.Set(""), hasGoal = false, plan = false))
        assertNotNull(goalProblem(GoalCommand.Set("a".repeat(GOAL_CHARS + 1)), false, false))
        assertNull(goalProblem(GoalCommand.Set("🦊".repeat(GOAL_CHARS)), false, false))
        assertNotNull(goalProblem(GoalCommand.Set("Ship it"), hasGoal = false, plan = true))
        assertNull(goalProblem(GoalCommand.Set("Ship it"), hasGoal = true, plan = false))
        assertNotNull(goalHint("/go", hasGoal = false))
        assertNull(goalHint("/tmp/file", hasGoal = false))
    }

    @Test
    fun offersToResumeAGoalThatSomethingHolds() {
        assertEquals("pause", goalState(chat())?.action)
        assertEquals("resume", goalState(chat(paused = true))?.action)
        assertEquals("resume", goalState(chat(execution = "failed"))?.action)
        val moving =
            chat(execution = "cancelled")
                .copy(codingAgentSwitch = CodingAgentSwitch(provider = "claude", error = null))
        assertEquals("pause", goalState(moving)?.action)
        assertEquals("resume", goalState(moving.copy(codingAgentSwitch = null))?.action)
        assertEquals("resume", goalState(planned("succeeded"))?.action)
        assertEquals("pause", goalState(planned("running"))?.action)
        for (status in listOf("paused", "blocked", "limited")) assertEquals(
            "resume",
            goalState(chat(status))?.action,
        )
        assertNull(goalState(chat("completed"))?.action)
        assertNull(goalState(chat().copy(goal = null)))
    }

    @Test
    fun showsTheNextTurnAsWorkRatherThanAScheduledWait() {
        assertNull(liveWakeup(chat(wakeup = wakeup)))
        assertEquals(GOAL_CONTINUES, waitStatus(wakeup, 10))

        val row = buildFeed(listOf(chat(wakeup = wakeup))).running.single()
        assertEquals(GOAL_CONTINUES, row.statusLabel)
        assertFalse(row.working)

        val event =
            ChatEvent(
                id = 3,
                chatId = "chat",
                createdAt = 5,
                type = "chat.wakeup",
                text = "Continuing toward the goal",
                payload = wireJson.encodeToJsonElement(wakeup).jsonObject,
            )
        val entry = timelineEntries(listOf(event), chat = true).single()
        assertTrue(entry.goal)
        assertNull(entry.wait)
    }
}
