package build.cairn.app.ui

import build.cairn.app.data.Chat
import build.cairn.app.data.LiveSnapshot
import build.cairn.app.data.ReadingPosition
import build.cairn.app.data.Workspace
import build.cairn.contracts.ConversationGroup
import build.cairn.contracts.SnoozeTrigger
import org.junit.Assert.*
import org.junit.Test

class ConversationQueueTest {
    private val first =
        Chat(
            id = "46d045dd-9bce-51e3-8a99-65aa9384efc9",
            title = "Zulu",
            projectId = "one",
            status = "succeeded",
            updatedAt = 10,
            unread = true,
        )
    private val second =
        Chat(
            id = "46d045dd-9bce-51e3-8a99-65aa9384efca",
            title = "Alpha",
            projectId = "two",
            status = "failed",
            updatedAt = 20,
        )
    private val third =
        first.copy(
            id = "46d045dd-9bce-51e3-8a99-65aa9384efcb",
            snoozedUntil = 70,
            title = "Waiting",
            updatedAt = 15,
        )
    private val all = listOf(first, second, third)

    @Test
    fun filtersIntersectMembershipAndProjectsAndExcludeDeletedRows() {
        val group =
            ConversationGroup(
                id = "release",
                name = "Release",
                chatIds = listOf(first.id, second.id),
            )
        val filters = ConversationFilters(group = group.id)
        assertEquals(listOf(first, second), filters.conversations(all, listOf(group)))
        assertEquals(
            listOf(second),
            filters.copy(project = "two").conversations(all, listOf(group)),
        )
        assertEquals(emptyList<Chat>(), filters.conversations(all, emptyList()))
        assertEquals(
            emptyList<Chat>(),
            filters.conversations(listOf(first.copy(lifecycle = "deleted")), listOf(group)),
        )
    }

    @Test
    fun queueUsesFeedRulesAndAdvancesWithoutWrapping() {
        val feed = buildFeed(all, now = 50)
        assertEquals(
            second.id,
            feed.queue(QueueSection.ATTENTION, QueueSort.PRIORITY).single().chatId,
        )
        assertEquals(first.id, feed.queue(QueueSection.UNREAD, QueueSort.PRIORITY).single().chatId)
        assertEquals(third.id, feed.queue(QueueSection.SNOOZED, QueueSort.PRIORITY).single().chatId)
        val rows = feed.queue(QueueSection.ALL, QueueSort.OLDEST)
        assertEquals(listOf(first.id, third.id, second.id), rows.map { it.chatId })
        assertEquals(second.id, feed.queue(QueueSection.ALL, QueueSort.TITLE).first().chatId)
        assertEquals(third.id, rows.nextAfter(setOf(rows.first().key))?.chatId)
        assertNull(rows.nextAfter(setOf(rows.last().key)))
    }

    @Test
    fun localTitlesFoldWhitespaceAndCaseButRespectAccentsAndOrder() {
        val chats =
            listOf(
                first.copy(title = "RÉVISION   sans interruption"),
                second.copy(title = "Révision interruption sans"),
            )
        fun find(query: String) = searchWorkspace(query, chats, Workspace()).map { it.id }
        assertEquals(listOf(first.id), find("\"révision sans\""))
        assertEquals(emptyList<String>(), find("revision"))
        assertEquals(listOf(first.id, second.id), find("sans révision"))
    }

    @Test
    fun aChangedTurnOrSnoozeInvalidatesTheSelection() {
        val selected = buildFeed(all, now = 50).unread.single()
        assertTrue(selected.sameObservation(selected.copy(title = "Name")))
        assertFalse(selected.sameObservation(selected.copy(readAt = 25)))
        assertFalse(selected.sameObservation(selected.copy(snoozeAt = 25)))
        assertFalse(selected.sameObservation(selected.copy(unread = false)))
        assertFalse(selected.sameObservation(selected.copy(wakeAt = 25)))
        assertFalse(selected.sameObservation(null))
        val snoozed =
            buildFeed(listOf(third.copy(snoozeTrigger = SnoozeTrigger.attention)), now = 50)
                .waiting
                .single()
        assertEquals(SnoozeTrigger.attention, snoozed.snoozeTrigger)
        assertFalse(snoozed.sameObservation(snoozed.copy(snoozeTrigger = null)))
        assertFalse(snoozed.sameObservation(snoozed.copy(snoozeTrigger = SnoozeTrigger.quota)))
    }

    @Test
    fun joiningLatestOverridesAPausedReadingPositionOnlyForThisOpening() {
        val paused = ReadingPosition(index = 4, offset = 33, follow = false, firstEvent = 22)
        val snapshot = LiveSnapshot(position = paused)
        assertTrue(snapshot.openingPosition(joinLatest = true)?.follow == true)
        assertEquals(paused, snapshot.openingPosition(joinLatest = false))
    }

    @Test
    fun unreadPriorityPutsAnOlderQuestionAheadOfANewerReply() {
        val feed =
            buildFeed(
                listOf(first, second.copy(unread = true, pendingQuestions = 1, updatedAt = 5)),
                now = 50,
            )
        assertEquals(second.id, feed.queue(QueueSection.UNREAD, QueueSort.PRIORITY).first().chatId)
        assertEquals(first.id, feed.queue(QueueSection.UNREAD, QueueSort.NEWEST).first().chatId)
    }

    @Test
    fun quotaTriggerRequiresAnActiveQuotaWait() {
        assertTrue(
            second.copy(status = "queued", accountWaitReason = "Usage exhausted.").awaitingQuota()
        )
        assertFalse(
            second.copy(status = "queued", accountWaitReason = "Waiting for a node").awaitingQuota()
        )
        assertFalse(second.copy(accountWaitReason = "Usage exhausted.").awaitingQuota())
    }
}
