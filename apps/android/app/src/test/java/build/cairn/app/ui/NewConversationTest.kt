package build.cairn.app.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import build.cairn.app.data.AccessPolicy
import build.cairn.app.data.Agent
import build.cairn.app.data.Chat
import build.cairn.app.data.ChatDraft
import build.cairn.app.data.ConversationTarget
import build.cairn.app.data.Project
import build.cairn.contracts.ChatRequester
import build.cairn.contracts.McpTools
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NewConversationTest {
    private val main = "00000000-0000-4000-8000-000000000001"
    private val site = "00000000-0000-4000-8000-000000000002"
    private val web = "00000000-0000-4000-8000-000000000003"
    private val api = "00000000-0000-4000-8000-000000000004"
    private val agents =
        listOf(
            agent(main, null),
            agent(site, listOf(web)),
        )
    private val projects = listOf(Project(id = web, name = "Web"), Project(id = api, name = "API"))
    private val nowhere = ConversationTarget("", "")

    private fun agent(id: String, allowed: List<String>?) =
        Agent(
            id = id,
            name = id,
            revision = "r",
            createdAt = 0,
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            access =
                AccessPolicy(
                    mcpTools = McpTools(emptyMap()),
                    projects = allowed,
                    skills = null,
                    mcps = null,
                ),
        )

    private fun chat(id: String, agent: String, project: String?, updatedAt: Long) =
        Chat(id = id, agentId = agent, projectId = project, updatedAt = updatedAt)

    @Test
    fun `recents keep distinct places, most recent first`() {
        val chats =
            listOf(
                chat("1", main, web, 1),
                chat("2", main, null, 3),
                chat("3", main, web, 5),
                chat("4", site, web, 4),
            )

        assertEquals(
            listOf(
                ConversationTarget(main, web),
                ConversationTarget(site, web),
                ConversationTarget(main, ""),
            ),
            recentTargets(chats, agents, projects, null, nowhere),
        )
        assertEquals(
            listOf(ConversationTarget(site, web)),
            recentTargets(chats, agents, projects, null, ConversationTarget(main, web), 1),
        )
    }

    @Test
    fun `recents leave out places the reader cannot start in`() {
        val chats =
            listOf(
                chat("gone agent", "old", web, 9),
                chat("gone project", main, "old", 8),
                chat("closed project", site, api, 7),
                chat("delegated", main, api, 6)
                    .copy(requester = ChatRequester(chatId = "1", title = "Parent")),
                chat("allowed", site, web, 5),
                chat("other member's agent", main, web, 4),
            )

        assertEquals(
            listOf(ConversationTarget(site, web)),
            recentTargets(chats, agents, projects, listOf(site), nowhere),
        )
    }

    @Test
    fun `other drafts are the unsent ones the reader may still send`() {
        val open = newDraftKey(main, "")
        val drafts =
            mapOf(
                open to ChatDraft(text = "ouvert"),
                newDraftKey(main, web) to ChatDraft(text = "gardé"),
                newDraftKey(main, api) to ChatDraft(text = "  "),
                newDraftKey(site, web) to ChatDraft(text = "interdit"),
                "7da5b743" to ChatDraft(text = "conversation existante"),
            )

        assertEquals(
            listOf(ConversationTarget(main, web)),
            otherNewDrafts(drafts, open, listOf(main)).map { it.page },
        )
    }

    @Test
    fun `dock field folds on the way down only after a real scroll`() {
        val scroll = DockScroll(48f)
        fun move(y: Float) =
            scroll.onPostScroll(Offset(0f, y), Offset.Zero, NestedScrollSource.UserInput)

        move(-30f)
        move(10f)
        move(-30f)
        assertTrue(scroll.shown)
        move(-30f)
        assertFalse(scroll.shown)
        move(60f)
        assertTrue(scroll.shown)
    }

    @Test
    fun `dock field returns when nothing is left to scroll`() {
        val scroll = DockScroll(48f)
        scroll.onPostScroll(Offset(0f, -60f), Offset.Zero, NestedScrollSource.UserInput)
        assertFalse(scroll.shown)
        // The end of a long list keeps it folded.
        scroll.onPostScroll(Offset.Zero, Offset(0f, -20f), NestedScrollSource.UserInput)
        assertFalse(scroll.shown)
        scroll.onPostScroll(Offset.Zero, Offset(0f, 1f), NestedScrollSource.UserInput)
        assertTrue(scroll.shown)
    }

    @Test
    fun `a draft card names the place chosen from the composer`() {
        val chosen = ConversationTarget(site, web)
        val drafts = mapOf(newDraftKey(main, "") to ChatDraft(text = "gardé", target = chosen))
        val card = otherNewDrafts(drafts, newDraftKey(main, web), null).single()

        assertEquals(chosen, card.target)
        assertEquals(ConversationTarget(main, ""), card.page)
        assertTrue(otherNewDrafts(drafts, "", listOf(main)).isEmpty())
    }

    @Test
    fun `a project the agent may not use is dropped`() {
        assertEquals(web, allowedProject(agents, projects, site, web))
        assertEquals("", allowedProject(agents, projects, site, api))
        assertEquals(api, allowedProject(agents, projects, main, api))
        assertEquals("", allowedProject(agents, projects, main, "gone"))
        assertEquals("", allowedProject(agents, projects, "gone", web))
    }
}
