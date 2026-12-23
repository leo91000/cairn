package build.cairn.app.ui

import androidx.compose.runtime.*
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue

internal class FilAttentionCases(private val compose: ComposeContentTestRule) {
    fun navigationBadge() {
        var attention by mutableStateOf(FilAttention(toRead = 2))
        compose.setContent {
            CairnTheme { CairnDock("missions", {}, {}, attention = attention) }
        }
        compose.onNodeWithContentDescription("2 à lire").assertIsDisplayed()
        compose.runOnIdle { attention = FilAttention(needsYou = 1, toRead = 2) }
        compose.onNodeWithContentDescription("1 pour vous · 2 à lire").assertIsDisplayed()
        compose.onNodeWithContentDescription("2 à lire").assertDoesNotExist()
        compose.runOnIdle { attention = FilAttention() }
        compose.onNodeWithContentDescription("1 pour vous · 2 à lire").assertDoesNotExist()
    }

    fun avatarLoaderAnimatesOnlyWhileWorking() {
        var item by
            mutableStateOf(
                FeedItem(
                    "chat",
                    FeedKind.RUNNING_CHAT,
                    "Work",
                    "",
                    "Agent",
                    "agent",
                    working = true,
                    statusLabel = "En cours",
                )
            )
        compose.mainClock.autoAdvance = false
        compose.setContent { CairnTheme { FilAvatar(item, 28.dp) } }
        compose.mainClock.advanceTimeByFrame()
        compose.onNodeWithContentDescription(item.statusLabel).assertIsDisplayed()
        val first = workingPixels()
        compose.mainClock.advanceTimeBy(256)
        assertFalse("The working comet must visibly turn", first.contentEquals(workingPixels()))

        compose.runOnIdle { item = item.copy(working = false, statusLabel = "En attente") }
        compose.mainClock.advanceTimeByFrame()
        val queued = markPixels()
        compose.mainClock.advanceTimeBy(256)
        assertTrue("Queued work must stay still", queued.contentEquals(markPixels()))

        compose.mainClock.autoAdvance = true
        compose.runOnIdle {
            item = item.copy(kind = FeedKind.UNREAD_CHAT, finished = true, statusLabel = "Terminé")
        }
        compose.onNodeWithTag("fil-mark").assertDoesNotExist()
    }

    /** The dock keeps its four destinations while its field folds away. */
    fun dockFieldFoldsAway() {
        var shown by mutableStateOf(true)
        var created = 0
        val opened = mutableListOf<String>()
        compose.setContent {
            CairnTheme {
                CairnDock(
                    "fil",
                    { opened += it },
                    { created++ },
                    agent = DockAgent("Designer", "designer"),
                    showField = shown,
                )
            }
        }
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        compose.onNodeWithContentDescription("Agents").performClick()
        compose.runOnIdle {
            assertEquals(1, created)
            assertEquals(listOf("agents"), opened)
            shown = false
        }
        compose.onNodeWithContentDescription("Nouvelle conversation").assertDoesNotExist()
        for (tab in listOf("Fil", "Agents", "Règles", "Réglages")) compose
            .onNodeWithContentDescription(tab)
            .assertIsDisplayed()
    }

    fun conversationActions() {
        var item by
            mutableStateOf(
                FeedItem(
                    key = "chat:result",
                    kind = FeedKind.UNREAD_CHAT,
                    title = "Résultat à lire",
                    subtitle = "",
                    agent = "Agent",
                    agentKey = "agent",
                    chatId = "result",
                    unread = true,
                    readAt = 1000,
                )
            )
        val done = mutableListOf<String>()
        var shown by mutableStateOf(true)
        compose.setContent {
            CairnTheme {
                if (shown)
                    FilActionsSheet(
                        item,
                        now = 0,
                        close = { shown = false },
                        open = { done += "open" },
                        markRead = { done += "read" },
                        snooze = { done += "snooze" },
                        restore = { done += "restore" },
                        delete = { done += "delete" },
                    )
            }
        }
        fun choose(label: String) {
            compose.onNodeWithText(label).performScrollTo().performClick()
            compose.runOnIdle {
                assertFalse("An action closes the sheet", shown)
                shown = true
            }
        }
        choose("Marquer comme lue")
        compose.runOnIdle { item = item.copy(unread = false) }
        compose.onNodeWithText("Marquer comme lue").assertDoesNotExist()
        choose("Reporter jusqu’à…")
        choose("Supprimer")
        compose.runOnIdle { item = item.copy(kind = FeedKind.SNOOZED) }
        compose.onNodeWithText("Reporter jusqu’à…").assertDoesNotExist()
        choose("Rétablir")
        choose("Ouvrir la conversation")
        compose.runOnIdle {
            assertEquals(listOf("read", "snooze", "delete", "restore", "open"), done)
        }
    }

    private fun workingPixels(): IntArray {
        val bitmap =
            compose
                .onNodeWithTag("chat-working-avatar", useUnmergedTree = true)
                .captureToImage()
                .asAndroidBitmap()
        return IntArray(bitmap.width * bitmap.height).also {
            bitmap.getPixels(it, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
        }
    }

    private fun markPixels(): IntArray {
        val bitmap = compose.onNodeWithTag("fil-mark").captureToImage().asAndroidBitmap()
        return IntArray(bitmap.width * bitmap.height).also {
            bitmap.getPixels(it, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
        }
    }
}
