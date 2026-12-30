package build.cairn.app.ui

import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.app.data.*
import build.cairn.contracts.TimelineContent
import java.util.concurrent.TimeUnit
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/** The same native review, including the HTTP payloads, on Android and Robolectric. */
abstract class CodeReviewCases {
    @get:Rule val compose = createComposeRule()

    private val revision =
        ReviewRevision(
            "rev-a",
            "repo",
            "Atlas",
            "turn-1",
            "turn",
            "failed",
            "2026-01-02T03:04:05Z",
            2,
            emptyList(),
            head = "0123456789",
            base = "9876543210",
        )
    private val file =
        ReviewFile(
            "a.txt",
            kind = "modified",
            added = 1,
            removed = 1,
            binary = false,
            truncated = false,
            read = false,
        )
    private val detail =
        ReviewDetail(revision, listOf(file, file.copy(path = "b.txt")), listOf(), "batch", true)

    private inline fun <reified T> MockWebServer.reply(data: T) {
        enqueue(
            MockResponse()
                .setHeader("Content-Type", "application/json")
                .setBody(wireJson.encodeToString(data))
        )
    }

    private fun MockWebServer.mount(
        refresh: State<String> = mutableStateOf("initial"),
        timeline: List<TimelineCard> = emptyList(),
    ) {
        val api = CairnApi(url("/"), NoOpSessionVault(), installationId = "fixture")
        compose.setContent {
            CairnTheme {
                CodeReviewScreen(
                    api,
                    Chat(id = "chat", revision = refresh.value),
                    timeline,
                    { throw it },
                ) {}
            }
        }
        click("Atlas · Tour")
    }

    private fun await(text: String) {
        compose.waitUntil(20000) {
            compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() &&
                compose
                    .onAllNodes(hasContentDescription("Actualiser") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
        }
    }

    private fun click(text: String) {
        await(text)
        compose.onNodeWithText(text).performClick()
    }

    private fun annotate(label: String, comment: String) {
        compose.onNodeWithContentDescription(label).performClick()
        compose.onNodeWithTag("review-comment").performTextInput(comment)
        click("Ajouter")
    }

    @Test
    fun sentCommentsAreGroupedAndCanBeCollapsedWithoutParsingCodeAsMarkup() {
        val hash = "a".repeat(40)
        val note = ReviewNote("src/a.kt", "old", 8, "val color = 1", "Keep red")
        val review =
            SentReview(
                "Atlas",
                "project",
                "turn",
                "rev",
                "turn",
                hash,
                hash,
                listOf(note, note.copy(side = "new", comment = "**literal**")),
            )
        val text = reviewPrefix + Json.encodeToString(review)
        assertEquals(review, sentReview(text))
        assertNull(sentReview(text + " extra"))
        assertNull(
            sentReview(
                reviewPrefix + Json.encodeToString(review.copy(annotations = List(33) { note }))
            )
        )
        assertNull(
            sentReview(
                reviewPrefix +
                    Json.encodeToString(review.copy(annotations = listOf(note.copy(line = 0))))
            )
        )
        compose.setContent {
            CairnTheme {
                ReviewMessage(checkNotNull(sentReview(text)))
            }
        }
        compose.onNodeWithText("2 commentaires · 1 fichier").assertExists()
        compose.onNodeWithText("Avant · ligne 8").assertExists()
        compose.onNodeWithText("Après · ligne 8").assertExists()
        compose.onNodeWithText("**literal**").assertExists()
        compose.onNodeWithText("src/a.kt").performClick()
        compose.onNodeWithText("Keep red").assertDoesNotExist()
    }

    @Test
    fun largeReviewComposesVisibleRowsAndAppendsTheNextPage() {
        MockWebServer().use { server ->
            val files = List(400) { file.copy(path = "File${it.toString().padStart(3, '0')}.kt") }
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail.copy(files = files))
            repeat(2) { page ->
                val lines =
                    List(200) { index ->
                        val n = 200 * page + index + 1
                        ReviewDiffLine(newLine = n, text = "val number = $n")
                    }
                server.reply(ReviewPage(lines, if (page == 0) 200 else null))
            }
            server.mount()
            await("File000.kt")
            compose.onNodeWithText("File399.kt").assertDoesNotExist()
            compose.onNodeWithTag("review-files").performScrollToIndex(400)
            click("File399.kt")
            await("+ val number = 1")
            val first = compose.onNodeWithText("+ val number = 1").fetchSemanticsNode()
            assertTrue(
                first.config[androidx.compose.ui.semantics.SemanticsProperties.Text]
                    .first()
                    .spanStyles
                    .isNotEmpty()
            )
            compose.onNodeWithText("+ val number = 200").assertDoesNotExist()
            val list = compose.onNodeWithTag("review-diff")
            list.performScrollToIndex(201)
            click("Charger la suite")
            await("+ val number = 201")
            list.performScrollToIndex(400)
            await("+ val number = 400")
            compose.onNodeWithText("+ val number = 1").assertDoesNotExist()
            assertEquals(4, server.requestCount)
        }
    }

    @Test
    fun loadsOnlyRequestedLinesAndSendsBothSidesInOneBatch() {
        MockWebServer().use { server ->
            val old = ReviewDraft("first", "a.txt", "old", 8, "Review this", "alpha", false, false)
            val added =
                old.copy(
                    id = "second",
                    path = "b.txt",
                    side = "new",
                    line = 20,
                    comment = "Check this",
                    excerpt = "beta",
                )
            val marked = detail.copy(files = listOf(file.copy(read = true), detail.files.last()))
            val one = marked.copy(drafts = listOf(old))
            val next =
                old.copy(
                    id = "next",
                    line = 9,
                    side = "new",
                    comment = "Second page MY_[secret retiré]",
                    excerpt = "next",
                )
            val two = marked.copy(drafts = listOf(old, next))
            val three = marked.copy(drafts = listOf(old, next, added), version = "three")
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail)
            server.reply(marked)
            server.reply(ReviewPage(listOf(ReviewDiffLine(oldLine = 8, text = "alpha")), 1))
            server.reply(ReviewPage(listOf(ReviewDiffLine(newLine = 9, text = "next"))))
            server.reply(one)
            server.reply(two)
            server.reply(ReviewPage(listOf(ReviewDiffLine(newLine = 20, text = "beta"))))
            server.reply(three)
            server.enqueue(
                MockResponse()
                    .setResponseCode(503)
                    .setBody("""{"error":"Installation connection lost"}""")
            )
            server.reply(marked)
            server.mount()

            await("a.txt")
            compose.onNodeWithContentDescription("Fichier lu : a.txt").performClick()
            await("1 / 2 fichiers lus")
            click("Non lus")
            compose.onNodeWithText("a.txt").assertDoesNotExist()
            compose.onNodeWithText("b.txt").assertExists()
            click("Non lus")
            click("a.txt")
            click("Charger la suite")
            await("+ next")
            annotate("Avant, ligne 8", old.comment)
            await("Annotations (1)")
            annotate("Après, ligne 9", "Second page MY_SECRET=synthetic-password")
            await("Annotations (2)")
            compose.onNodeWithContentDescription("Retour").performClick()
            click("b.txt")
            await("+ beta")
            annotate("Après, ligne 20", added.comment)
            click("Annotations (3)")
            compose.onNodeWithText(old.comment).assertExists()
            compose.onNodeWithText(added.comment).assertExists()
            click("Envoyer à l’agent (3)")
            await("Installation connection lost")
            click("Envoyer à l’agent (3)")
            await("Annotations envoyées.")
            compose.onNodeWithText("Retour à la conversation").assertExists()

            val requests =
                List(server.requestCount) {
                    val request = checkNotNull(server.takeRequest(1, TimeUnit.SECONDS))
                    assertEquals("/api/installations/fixture/api/chats/chat/review", request.path)
                    assertEquals("POST", request.method)
                    Json.parseToJsonElement(request.body.readUtf8()).jsonObject
                }
            assertEquals(
                listOf(
                    "list",
                    "open",
                    "mark",
                    "file",
                    "file",
                    "draft",
                    "draft",
                    "file",
                    "draft",
                    "send",
                    "send",
                ),
                requests.map { it.getValue("action").jsonPrimitive.content },
            )
            assertEquals(JsonPrimitive(1), requests[4]["offset"])
            listOf(old, next, added)
                .zip(requests.filter { it["action"] == JsonPrimitive("draft") })
                .forEach { (expected, saved) ->
                    assertEquals(JsonPrimitive(expected.path), saved["path"])
                    assertEquals(JsonPrimitive(expected.line), saved["line"])
                    assertEquals(JsonPrimitive(expected.side), saved["side"])
                    assertEquals(JsonPrimitive(expected.comment), saved["comment"])
                }
            assertEquals(JsonPrimitive("three"), requests.last()["version"])
            assertEquals(requests[requests.lastIndex - 1], requests.last())
        }
    }

    @Test
    fun newTurnClearsGuideAndBlocksStaleBatchUntilRemoved() {
        MockWebServer().use { server ->
            val stamp = mutableStateOf("first")
            val stale = ReviewDraft("first", "a.txt", "old", 8, "Review this", "alpha", true, false)
            val newer = revision.copy(revision = "rev-b", turnId = "turn-2")
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail)
            server.reply(ReviewGuide(revision, "Guide A"))
            server.reply(ReviewList(listOf(revision)))
            server.reply(ReviewList(listOf(newer, revision)))
            server.reply(detail.copy(latest = false, drafts = listOf(stale)))
            server.reply(detail.copy(latest = false))
            server.mount(stamp)
            click("Guide de revue")
            await("Guide A")
            compose.runOnIdle { stamp.value = "second" }
            click("Annotations (1)")
            compose.onNodeWithText("Obsolète").assertExists()
            compose.onNodeWithText("Envoyer à l’agent (1)").assertIsNotEnabled()
            compose.onNodeWithContentDescription("Retirer l’annotation").performClick()
            await("Envoyer à l’agent (0)")
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithText("Guide A").assertDoesNotExist()
            compose.onNodeWithText("Guide de revue").assertDoesNotExist()
        }
    }

    @Test
    fun partialReviewIsReadOnlyForGuidesAndDeliveryAndRevocationClearsPrivateState() {
        MockWebServer().use { server ->
            val partial = revision.copy(status = "partial")
            val moved = ReviewDraft("first", "a.txt", "new", 5, "Check me", "code", false, true)
            server.reply(ReviewList(listOf(partial)))
            server.reply(detail.copy(revision = partial, latest = false, drafts = listOf(moved)))
            server.reply(
                ReviewPage(listOf(ReviewDiffLine(oldLine = 4, newLine = 5, text = "code")))
            )
            server.enqueue(
                MockResponse().setResponseCode(403).setBody("""{"error":"Access revoked."}""")
            )
            server.mount()

            await("a.txt")
            compose.onNodeWithText("Guide de revue").assertDoesNotExist()
            click("a.txt")
            await("Ce diff peut encore changer. Attendez la fin du tour pour annoter.")
            compose.onNodeWithContentDescription("Avant, ligne 4").assertIsNotEnabled()
            compose.onNodeWithContentDescription("Après, ligne 5").assertIsNotEnabled()
            compose.onNodeWithTag("review-comment").assertDoesNotExist()
            click("Annotations (1)")
            compose.onNodeWithText("Repositionnée").assertExists()
            compose.onNodeWithText("Check me").assertExists()
            compose.onNodeWithText("Envoyer à l’agent (1)").assertIsNotEnabled()
            compose.onNodeWithContentDescription("Actualiser").performClick()
            await("Access revoked.")
            compose.onNodeWithText("Check me").assertDoesNotExist()
            compose.onNodeWithText("Atlas · Tour").assertDoesNotExist()
        }
    }

    @Test
    fun newerCaptureBeforeGuideDeliveryIsNeverPresented() {
        MockWebServer().use { server ->
            val newer = revision.copy(revision = "rev-b", status = "partial")
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail)
            server.reply(ReviewGuide(revision, "Guide A"))
            server.reply(ReviewList(listOf(newer, revision)))
            server.mount()
            click("Guide de revue")
            await("Révision antérieure. Revenez à la liste pour ouvrir la dernière version.")
            compose.onNodeWithText("Guide A").assertDoesNotExist()
        }
    }

    @Test
    fun provisionalCaptureWithoutChatUpdateInvalidatesVisibleGuide() {
        MockWebServer().use { server ->
            val newer = revision.copy(revision = "rev-b", status = "partial")
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail)
            server.reply(ReviewGuide(revision, "Guide A"))
            server.reply(ReviewList(listOf(revision)))
            server.reply(ReviewList(listOf(newer, revision)))
            server.mount()
            click("Guide de revue")
            await("Guide A")
            compose.mainClock.advanceTimeBy(5100)
            await("Révision antérieure. Revenez à la liste pour ouvrir la dernière version.")
            compose.onNodeWithText("Guide A").assertDoesNotExist()
            assertEquals(5, server.requestCount)
        }
    }

    @Test
    fun labelsDeliveredTurnFromLoadedUserCardInThisConversationOnly() {
        MockWebServer().use { server ->
            val prompt =
                TimelineContent.A(
                    attachments = emptyList(),
                    messageId = revision.turnId,
                    sentAt = 1,
                    text = "Refactor the invoice",
                )
            val entry =
                TimelineCard(
                    attempt = 0,
                    chatId = "chat",
                    content = prompt,
                    createdAt = 1,
                    id = "u",
                    position = 1,
                    revision = 1,
                    source = 1,
                    turn = 1,
                    updatedAt = 1,
                )
            val foreign =
                entry.copy(chatId = "other", content = prompt.copy(text = "Unrelated request"))
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail)
            server.mount(timeline = listOf(entry, foreign))
            await(prompt.text)
            compose.onNodeWithContentDescription("Retour").performClick()
            await(prompt.text)
            compose.onNodeWithText("Unrelated request").assertDoesNotExist()
        }
    }

    @Test
    fun fileMetadataShowsExecutableBitAndMissingFinalNewlineOnEachSide() {
        MockWebServer().use { server ->
            val script = file.copy(oldMode = "100644", newMode = "100755", oldNoNewline = true)
            val text =
                file.copy(
                    path = "b.txt",
                    oldMode = "100644",
                    newMode = "100644",
                    newNoNewline = true,
                )
            server.reply(ReviewList(listOf(revision)))
            server.reply(detail.copy(files = listOf(script, text)))
            server.reply(ReviewPage(emptyList()))
            server.reply(ReviewPage(emptyList()))
            server.mount()

            click("a.txt")
            await("Aucune ligne de texte à afficher.")
            compose.onNodeWithText("Mode Git · 100644 → 100755").assertExists()
            compose.onNodeWithText("Saut de ligne final absent · avant").assertExists()
            compose.onNodeWithContentDescription("Retour").performClick()
            click("b.txt")
            await("Aucune ligne de texte à afficher.")
            compose.onNodeWithText("Mode Git · 100644 → 100644").assertDoesNotExist()
            compose.onNodeWithText("Saut de ligne final absent · après").assertExists()
        }
    }
}
