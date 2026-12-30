package build.cairn.app.ui

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.core.content.FileProvider
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.File
import java.io.RandomAccessFile
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/**
 * Queued follow-ups while the agent works: readable text, one inline action, the rest in a sheet.
 */
abstract class QueueStripCases {
    @get:Rule val compose = createComposeRule()

    protected open fun capture(name: String) = Unit

    private val long =
        "Également je ne vois pas de bouton pour mettre la file en pause sur Android, alors qu’il existe sur le web."
    private val messages =
        listOf(
            ChatMessage(
                id = "84118824-11e7-5c29-8a52-a6e7fe0f27d2",
                chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                text = long,
            ),
            ChatMessage(
                id = "f1cca79e-9de6-5e26-b7b0-ea7cbbcc6bdb",
                chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                text = "Et relance la CI une fois que c’est fait.",
            ),
            ChatMessage(
                id = "8db386b2-dd18-5953-b1cf-601fe4533502",
                chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                text = "Puis publie les screenshots.",
            ),
        )

    @Test
    fun queuedReviewKeepsItsPayloadAndHonorsPrivateQuestionRedaction() {
        val hash = "b".repeat(40)
        val note = ReviewNote("a.kt", "new", 8, "val color = 1", "Check contrast")
        val review = SentReview("Atlas", "p", "t", "r", "turn", hash, hash, listOf(note))
        val queued = messages[0].copy(text = reviewPrefix + Json.encodeToString(review))
        val hidden = queued.copy(id = messages[1].id, questionId = "hidden")
        var edited: String? = null
        compose.setContent {
            CairnTheme {
                QueueStrip(
                    pending = listOf(queued, hidden),
                    privateQuestions = setOf("hidden"),
                    comparisonTaskId = null,
                    expanded = true,
                    toggle = {},
                    busy = false,
                    canSteer = false,
                    paused = true,
                    edit = { edited = it.text },
                    steer = { fail() },
                    remove = {},
                    togglePause = {},
                    attachments = {},
                )
            }
        }
        compose.onNodeWithText("Réponse privée").assertExists()
        compose.onNodeWithText("Revue de code · Atlas · 1 commentaire · 1 fichier").performClick()
        compose.onNodeWithText("Check contrast").assertExists()
        compose.onNodeWithText("Modifier").performClick()
        compose.runOnIdle { assertEquals(queued.text, edited) }
    }

    @Test fun queuedMessagesStayReadableAndOfferEveryActionFromTheSheet() = queueJourney(false)

    @Test fun steeringAQueuedFalsePositiveRequiresFreshConsentEvenAfterCancel() = queueJourney(true)

    @Test
    fun onlyTheGeneratedComparisonTaskIsProtectedFromEditingAndSteering() {
        val task = messages.first()
        val followup = messages[1]
        var removed: String? = null
        var edited: String? = null

        compose.setContent {
            CairnTheme {
                Surface(Modifier.fillMaxSize().safeDrawingPadding()) {
                    QueueStrip(
                        pending = listOf(task, followup),
                        privateQuestions = emptySet(),
                        comparisonTaskId = task.id,
                        expanded = true,
                        toggle = {},
                        busy = false,
                        canSteer = true,
                        paused = false,
                        edit = { edited = it.id },
                        steer = { fail() },
                        remove = { removed = it.id },
                        togglePause = {},
                        attachments = {},
                    )
                }
            }
        }

        compose.onNodeWithText("Maintenant").assertDoesNotExist()
        compose.onNodeWithText(task.text).performClick()
        compose.onNodeWithTag("queued-message-sheet").assertExists()
        compose.onNodeWithText("Modifier").assertDoesNotExist()
        compose.onNodeWithText("Envoyer maintenant").assertDoesNotExist()
        compose.onNodeWithText("Retirer de la file").performClick()
        compose.runOnIdle { assertEquals(task.id, removed) }

        compose.onNodeWithText(followup.text).performClick()
        compose.onNodeWithText("Envoyer maintenant").assertIsEnabled()
        compose.onNodeWithText("Modifier").performClick()
        compose.runOnIdle { assertEquals(followup.id, edited) }
    }

    private fun queueJourney(review: Boolean) {
        val synthetic = "ghp_0123456789abcdefghij"
        val queued =
            if (review)
                messages.mapIndexed { index, message ->
                    if (index == 0) message.copy(text = synthetic) else message
                }
            else messages
        MockWebServer().use { server ->
            val calls = CopyOnWriteArrayList<Triple<String, String, String>>()
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Refonte de la file",
                    agentName = "Agent principal",
                    status = "running",
                    execution =
                        ConversationExecution(
                            chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                            status = "running",
                        ),
                    messages = queued,
                    updatedAt = System.currentTimeMillis(),
                )
            // A neighbour enables the conversation pager, whose swipe must not steal the queue's.
            val neighbour =
                Chat(
                    id = "0788c8fb-8e0a-5fbf-a792-d3e259e21e5b",
                    title = "Conversation voisine",
                    agentName = "Agent principal",
                    updatedAt = chat.updatedAt - 60000,
                )
            val events =
                listOf(
                    ChatEvent(
                        id = 1,
                        createdAt = System.currentTimeMillis() - 60000,
                        type = "chat.user",
                        text = "Peux-tu revoir l’interface de la file d’attente ?",
                    ),
                    ChatEvent(
                        id = 2,
                        createdAt = System.currentTimeMillis() - 50000,
                        type = "turn.started",
                        text = "",
                    ),
                    ChatEvent(
                        id = 3,
                        createdAt = System.currentTimeMillis() - 40000,
                        type = "item.completed",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "item" to
                                        buildJsonObject {
                                            put("id", "answer")
                                            put("type", "agent_message")
                                            put(
                                                "text",
                                                "Je regarde le composant actuel et je prépare une version plus lisible.",
                                            )
                                        }
                                )
                            ),
                    ),
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (request.method in listOf("POST", "PUT", "DELETE"))
                            calls += Triple(request.method!!, path, request.body.readUtf8())
                        fun stream(
                            state: LiveState,
                            events: List<ChatEvent> = emptyList(),
                        ): MockResponse {
                            val frame =
                                "event: batch\nid: ${events.lastOrNull()?.id ?: 0}\ndata: ${wireJson.encodeToString(timelineBatch(events, state, true, false))}\n\n"
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody(frame)
                        }
                        val body =
                            when (path) {
                                "/api/installations/fixture/api/chats/stream" ->
                                    return stream(LiveState(chats = listOf(chat, neighbour)))
                                "/api/installations/fixture/api/chats/0788c8fb-8e0a-5fbf-a792-d3e259e21e5b/stream" ->
                                    return stream(LiveState(chat = neighbour))
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream" ->
                                    return stream(
                                        LiveState(chat = chat, execution = chat.execution),
                                        events,
                                    )
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(
                                            listOf(mainAgentFixture("Agent principal"))
                                        )
                                    )
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1" ->
                                    wireJson.encodeToString(chat)
                                "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
                                "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                else ->
                                    if (path.contains("/messages/")) {
                                        if (request.method == "DELETE") """{"deleted":true}"""
                                        else wireJson.encodeToString(queued.first())
                                    } else if (path.endsWith("/pause"))
                                        wireJson.encodeToString(chat)
                                    else if (path.endsWith("/models"))
                                        """{"connected":true,"models":[]}"""
                                    else if (request.method == "GET") "[]" else "{}"
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    if (!vm.state.value.session.authenticated)
                        vm.connect(server.url("/").toString())
                }
                CairnTheme("dark") {
                    Surface(
                        Modifier.fillMaxSize().safeDrawingPadding(),
                        color = MaterialTheme.colorScheme.background,
                    ) {
                        if (state.session.authenticated)
                            ChatScreen(
                                vm,
                                state,
                                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                                openChat = {},
                            )
                    }
                }
            }
            // Reading semantics pumps the main looper, where requests resume and clear `busy`.
            fun settle() =
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("conversation-queue")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
            compose.waitUntil(20000) {
                compose.onAllNodesWithTag("conversation-queue").fetchSemanticsNodes().isNotEmpty()
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Peux-tu revoir", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Envoyé quand l’agent aura fini · 3").assertIsDisplayed()
            if (review) {
                settle()
                compose.onNodeWithText("Maintenant").performClick()
                compose.onNodeWithText("Transmettre en clair").assertIsDisplayed()
                compose
                    .onNode(hasText(synthetic, substring = true) and hasAnyAncestor(isDialog()))
                    .assertDoesNotExist()
                compose.onNodeWithText("Annuler").performClick()
                compose.runOnIdle { assertTrue(calls.none { it.first == "PUT" }) }
                compose.onNodeWithText(synthetic).performClick()
                compose.onNodeWithText("Envoyer maintenant").performClick()
                compose.onNodeWithText("Transmettre en clair").performClick()
                compose.waitUntil(15000) { calls.any { it.first == "PUT" } }
                val request = calls.single { it.first == "PUT" }
                val sent = wireJson.parseToJsonElement(request.third).jsonObject
                assertEquals(JsonPrimitive("steer"), sent["mode"])
                assertEquals(JsonPrimitive(synthetic), sent["text"])
                assertEquals(JsonPrimitive(true), sent["allowSensitiveText"])
                settle()
                return
            }
            compose.onNodeWithText(long).assertIsDisplayed()
            compose.onNodeWithText("+ 2 autres messages").assertIsDisplayed()
            compose.onNodeWithText("Et relance la CI une fois que c’est fait.").assertDoesNotExist()
            // Only one inline action: editing and removal moved to the sheet.
            compose
                .onNodeWithContentDescription("Modifier le message en attente")
                .assertDoesNotExist()
            compose.onNodeWithContentDescription("Retirer le message").assertDoesNotExist()
            capture("queue-collapsed")

            compose.onNodeWithText("+ 2 autres messages").performClick()
            compose.onNodeWithText("Et relance la CI une fois que c’est fait.").assertIsDisplayed()
            compose.onNodeWithText("Puis publie les screenshots.").assertIsDisplayed()
            assertEquals(1, compose.onAllNodesWithText("Maintenant").fetchSemanticsNodes().size)
            capture("queue-expanded")
            compose.onNodeWithText("Réduire").performClick()
            compose.onNodeWithText("Puis publie les screenshots.").assertDoesNotExist()

            compose.onNodeWithText("Maintenant").performClick()
            compose.waitUntil(10000) {
                calls.any {
                    it.first == "PUT" &&
                        it.second ==
                            "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/messages/84118824-11e7-5c29-8a52-a6e7fe0f27d2"
                }
            }
            val steer =
                wireJson.parseToJsonElement(calls.first { it.first == "PUT" }.third).jsonObject
            assertEquals("steer", steer.getValue("mode").jsonPrimitive.content)
            assertFalse("allowSensitiveText" in steer)
            assertEquals(long, steer.getValue("text").jsonPrimitive.content)
            settle()

            // A refused-only draft still belongs to the user and must block queue editing.
            val app = ApplicationProvider.getApplicationContext<Application>()
            val oversized = File(app.cacheDir, "cairn-files/queue-oversized.png")
            oversized.parentFile!!.mkdirs()
            RandomAccessFile(oversized, "rw").use { it.setLength(MAX_ATTACHMENT_BYTES + 1) }
            val uri = FileProvider.getUriForFile(app, "${app.packageName}.files", oversized)
            compose.runOnIdle {
                app.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newUri(app.contentResolver, "oversized", uri))
            }
            compose.onNode(hasSetTextAction()).performSemanticsAction(SemanticsActions.PasteText)
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Trop lourd", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText(long).performClick()
            compose.onNodeWithText("Modifier").performClick()
            compose.runOnIdle {
                val draft = checkNotNull(vm.chatDrafts["6cc6efab-10af-54c7-a91b-dcff664166a1"])
                assertNull(draft.editing)
                assertEquals("", draft.text)
                assertEquals("queue-oversized.png", draft.rejected.single().name)
            }
            compose.onNodeWithContentDescription("Retirer queue-oversized.png").performClick()

            compose.onNodeWithText(long).performClick()
            compose.onNodeWithTag("queued-message-sheet").assertExists()
            listOf(
                    "Envoyer maintenant",
                    "Modifier",
                    "Mettre la file en pause",
                    "Retirer de la file",
                )
                .forEach {
                    compose.onNodeWithText(it).assertExists()
                }
            compose.onNodeWithText("L’agent le lit sans attendre la fin de sa tâche").assertExists()
            compose.waitForIdle()
            capture("queue-sheet")
            compose.onNodeWithText("Mettre la file en pause").performClick()
            compose.waitUntil(10000) {
                calls.any {
                    it.second ==
                        "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/pause"
                }
            }
            assertTrue(
                wireJson
                    .parseToJsonElement(calls.first { it.second.endsWith("/pause") }.third)
                    .jsonObject
                    .getValue("paused")
                    .jsonPrimitive
                    .boolean
            )
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("queued-message-sheet").fetchSemanticsNodes().isEmpty()
            }
            settle()

            compose.onNodeWithText(long).performClick()
            compose.onNodeWithText("Retirer de la file").performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Retirer ce message ?")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            assertTrue("Removal must be confirmed", calls.none { it.first == "DELETE" })
            compose.onNodeWithText("Annuler").performClick()

            compose
                .onNodeWithTag("chat-page:0788c8fb-8e0a-5fbf-a792-d3e259e21e5b")
                .assertDoesNotExist()
            compose.onAllNodesWithTag("queued-message").onFirst().performTouchInput { swipeLeft() }
            compose.onNodeWithText("Retirer", substring = false).assertIsDisplayed()
            compose
                .onNodeWithTag("chat-page:6cc6efab-10af-54c7-a91b-dcff664166a1")
                .assert(isSelected())
            assertTrue("A swipe only reveals removal", calls.none { it.first == "DELETE" })
            compose.onNodeWithText("Retirer", substring = false).performClick()
            compose.onNodeWithText("Confirmer").performClick()
            compose.waitUntil(10000) {
                calls.any {
                    it.first == "DELETE" &&
                        it.second ==
                            "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/messages/84118824-11e7-5c29-8a52-a6e7fe0f27d2"
                }
            }
            vm.api.closeStreams()
        }
    }
}
