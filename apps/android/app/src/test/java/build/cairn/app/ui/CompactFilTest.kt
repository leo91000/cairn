package build.cairn.app.ui

import build.cairn.app.data.*
import build.cairn.app.diagnostics.PerfScreen
import build.cairn.contracts.ChatRequester
import build.cairn.contracts.ConversationRequester
import org.junit.Assert.*
import org.junit.Test

class CompactFilTest {
    @Test
    fun `reading acknowledges errors and questions independently of their status`() {
        val chats =
            listOf(
                Chat(
                    id = "question",
                    pendingQuestions = 1,
                    status = "running",
                    unread = true,
                    readAt = 10,
                ),
                Chat(id = "error", status = "failed", unread = true, readAt = 20, finishedAt = 20),
                Chat(id = "working", status = "running"),
            )
        val before = buildFeed(chats)
        assertEquals(setOf("question", "error"), before.unread.map { it.chatId }.toSet())
        val after =
            buildFeed(
                chats,
                mapOf("chat:question" to 10L, "chat:error" to 20L),
            )
        assertTrue(after.unread.isEmpty())
        val attention = after.sections.first { it.kind == FeedSectionKind.NEEDS_YOU }
        assertEquals(setOf("question", "error"), attention.items.map { it.chatId }.toSet())
        assertEquals(listOf("working"), after.running.map { it.chatId })
        assertEquals(FeedKind.FAILED_CHAT, after.all.first { it.chatId == "error" }.kind)
        assertEquals(0, filAttention(after).count)
        assertEquals("En cours", after.running.single().statusLabel)
        assertEquals("Répondre", attention.items.first { it.chatId == "question" }.statusLabel)
        val newer =
            buildFeed(
                listOf(chats.first().copy(readAt = 30)),
                mapOf("chat:question" to 10L),
            )
        assertEquals(1, newer.unread.size)
        assertEquals("chat:question" to 30L, newer.unread.single().read)
    }

    @Test
    fun `sections keep feed order and hide empty groups with only recent collapsed by default`() {
        val chats =
            listOf(
                Chat(id = "result", status = "succeeded", unread = true),
                Chat(id = "future", status = "succeeded", snoozedUntil = 500),
                Chat(id = "failure", status = "failed", unread = true, updatedAt = 50),
                Chat(id = "running", status = "running", updatedAt = 30),
                Chat(id = "done", status = "succeeded", updatedAt = 10),
                Chat(id = "question", pendingQuestions = 1, updatedAt = 100),
                Chat(id = "latest-result", status = "succeeded", unread = true, finishedAt = 70),
            )
        val sections = buildFeed(chats, now = 100).sections
        assertEquals(FeedSectionKind.entries.toList(), sections.map { it.kind })
        assertEquals(
            listOf(
                listOf("question", "failure"),
                listOf("latest-result", "result"),
                listOf("running"),
                listOf("future"),
                listOf("done"),
            ),
            sections.map { section -> section.items.map { it.chatId } },
        )
        assertEquals(
            listOf(FeedSectionKind.RECENT),
            sections.filter { it.kind.collapsedByDefault }.map { it.kind },
        )
        assertEquals(
            listOf(FeedSectionKind.LIVE),
            buildFeed(chats.filter { it.id == "running" }).sections.map { it.kind },
        )
        assertTrue(buildFeed(emptyList()).sections.isEmpty())
    }

    @Test
    fun `delegated rows nest with their requester only within a section`() {
        val requester = ChatRequester(chatId = "parent", title = "Requester")
        val chats =
            listOf(
                Chat(id = "parent", status = "running"),
                Chat(id = "live-child", status = "running", requester = requester, updatedAt = 20),
                Chat(
                    id = "proof",
                    status = "running",
                    requester = ChatRequester(chatId = "live-child", title = "Child"),
                ),
                Chat(id = "recent-child", status = "succeeded", requester = requester),
            )
        val (live, recent) = buildFeed(chats).sections
        assertEquals(
            listOf("parent" to false, "live-child" to true, "proof" to true),
            threadFeed(live.items).map { (item, nested) -> item.chatId to nested },
        )
        assertEquals(listOf(0, 1, 2), threadFeed(live.items).map { it.depth })
        val split =
            buildFeed(
                chats.map { if (it.id == "live-child") it.copy(status = "succeeded") else it }
            )
        val depths = threadFeed(split.all).associate { it.item.key to it.depth }
        val proof = threadFeed(split.running, depths).single { it.item.chatId == "proof" }
        assertFalse(proof.nested)
        assertEquals(2, proof.depth)
        val (item, nested) = threadFeed(recent.items).single()
        assertEquals("recent-child", item.chatId)
        assertFalse(nested)
        assertEquals("parent", item.requester?.chatId)
    }

    @Test
    fun `completed delegated work stays available without a notification`() {
        val delegated =
            Chat(
                id = "child",
                status = "succeeded",
                unread = true,
                readAt = 20,
                finishedAt = 20,
                requestedBy = ConversationRequester(chatId = "parent"),
            )
        val feed = buildFeed(listOf(delegated))
        assertTrue(feed.unread.isEmpty())
        assertEquals("child", feed.all.single().chatId)
    }

    @Test
    fun `swipe order follows displayed sections and requester nesting`() {
        val requester = ChatRequester(chatId = "running", title = "En cours")
        val chats =
            listOf(
                Chat(id = "older-failed", status = "failed", updatedAt = 10),
                Chat(id = "newer-running", status = "running", updatedAt = 90),
                Chat(id = "question", pendingQuestions = 1, updatedAt = 50),
                Chat(id = "running", status = "running", updatedAt = 80),
                Chat(
                    id = "running-child",
                    status = "running",
                    requester = requester,
                    updatedAt = 20,
                ),
            )
        assertEquals(
            listOf(
                "chat:question",
                "chat:older-failed",
                "chat:newer-running",
                "chat:running",
                "chat:running-child",
            ),
            buildFeed(chats).keys(),
        )
    }

    @Test
    fun `direct settings destinations keep settings diagnostic classification`() {
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("atelier"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings/access"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings/app"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings/notifications"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings/account"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings/appearance"))
        assertEquals(PerfScreen.SETTINGS, PerfScreen.fromRoute("settings/search"))
    }
}
