package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.app.initializeSynchronousWorkManager
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ContextCompactionJourneyTest {
    @get:Rule val compose = createComposeRule()

    @org.junit.Before
    fun initializeWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @org.junit.After
    fun closeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    private fun item(vararg fields: Pair<String, Any>) = buildJsonObject {
        for ((key, value) in fields) when (value) {
            is Number -> put(key, value)
            else -> put(key, value.toString())
        }
    }

    @Test
    fun `context usage and a compaction show natively and compaction is requested explicitly`() {
        MockWebServer().use { server ->
            val chatId = "00000000-0000-4000-8000-000000000099"
            val calls = CopyOnWriteArrayList<Pair<String, String>>()
            val reads = AtomicInteger()
            val rejectRenames = AtomicBoolean()
            data class RenameAttempt(val read: Int, val body: JsonObject)
            val renames = CopyOnWriteArrayList<RenameAttempt>()

            fun assertRename(index: Int, title: String) {
                val (read, body) = renames[index]
                val previousRead = renames.getOrNull(index - 1)?.read ?: 0
                assertTrue("PUT ${index + 1} needs a fresh GET", read > previousRead)
                assertEquals("read-$read", body["revision"]!!.jsonPrimitive.content)
                assertEquals(title, body["title"]!!.jsonPrimitive.content)
                assertEquals(chatId, body["chatId"]!!.jsonPrimitive.content)
            }

            val deleted = AtomicBoolean()
            // The title the installation holds, which another client may have changed.
            val serverTitle = java.util.concurrent.atomic.AtomicReference<String?>(null)
            val chat =
                Chat(
                    id = chatId,
                    title = "Refonte du module",
                    revision = "r7",
                    agentName = "Cairn",
                    status = "succeeded",
                    provider = "claude",
                    execution = ConversationExecution(chatId = chatId, status = "succeeded"),
                    contextUsage =
                        ContextUsage(
                            contextTokens = 150_000,
                            contextWindow = 200_000,
                            cachedTokens = 120_000,
                            estimated = false,
                        ),
                    compaction =
                        ChatCompaction(supported = true, available = true, running = false),
                )
            val events =
                listOf(
                    ChatEvent(
                        id = 1,
                        createdAt = 1789315189000,
                        type = "chat.user",
                        text = "Refactorise le module de paiement",
                    ),
                    ChatEvent(
                        id = 2,
                        createdAt = 1789315190000,
                        type = "context.usage",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf("usage" to item("contextTokens" to 150_000))
                            ),
                    ),
                    ChatEvent(
                        id = 3,
                        createdAt = 1789315190100,
                        type = "item.started",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "item" to
                                        item(
                                            "id" to "compaction-1",
                                            "type" to "context_compaction",
                                            "status" to "in_progress",
                                        )
                                )
                            ),
                    ),
                    ChatEvent(
                        id = 4,
                        createdAt = 1789315190200,
                        type = "item.completed",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "item" to
                                        item(
                                            "id" to "compaction-1",
                                            "type" to "context_compaction",
                                            "status" to "completed",
                                            "trigger" to "auto",
                                            "pre_tokens" to 167_500,
                                            "post_tokens" to 9_100,
                                        )
                                )
                            ),
                    ),
                    ChatEvent(
                        id = 5,
                        createdAt = 1789315190300,
                        type = "item.completed",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "item" to
                                        item(
                                            "id" to "answer",
                                            "type" to "agent_message",
                                            "text" to "Le module est refactorisé.",
                                        )
                                )
                            ),
                    ),
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path.orEmpty().substringBefore('?')
                        val method = request.method.orEmpty()
                        if (
                            deleted.get() &&
                                path == "/api/installations/fixture/api/chats/$chatId/stream"
                        )
                            return MockResponse()
                                .setResponseCode(404)
                                .setHeader("Content-Type", "application/json")
                                .setBody("""{"error":"Chat not found"}""")
                        if (method in listOf("POST", "PUT", "DELETE")) calls += method to path
                        if (
                            method == "GET" &&
                                path == "/api/installations/fixture/api/chats/$chatId"
                        )
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(
                                    wireJson.encodeToString(
                                        chat.copy(
                                            title = serverTitle.get() ?: chat.title,
                                            revision = "read-${reads.incrementAndGet()}",
                                        )
                                    )
                                )
                        if (
                            method == "PUT" &&
                                path == "/api/installations/fixture/api/chats/$chatId"
                        ) {
                            val body =
                                wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                            renames += RenameAttempt(reads.get(), body)
                            val title = body["title"]!!.jsonPrimitive.content
                            if (rejectRenames.get())
                                return MockResponse()
                                    .setResponseCode(409)
                                    .setHeader("Content-Type", "application/json")
                                    .setBody(
                                        """{"error":"This conversation changed. Reload before renaming."}"""
                                    )
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(wireJson.encodeToString(chat.copy(title = title)))
                        }
                        val value =
                            when (path) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("csrf-fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(
                                            listOf(mainAgentFixture("Cairn"))
                                        )
                                    )
                                "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
                                "/api/installations/fixture/api/skills" -> "[]"
                                "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/chats/stream" ->
                                    return journeyTimelineStream(LiveState(chats = listOf(chat)))
                                "/api/installations/fixture/api/chats/$chatId/stream" ->
                                    return journeyTimelineStream(
                                        LiveState(chat = chat, execution = chat.execution),
                                        events,
                                    )
                                "/api/installations/fixture/api/chats/$chatId/compact" ->
                                    wireJson.encodeToString(
                                        chat.copy(
                                            compaction =
                                                ChatCompaction(
                                                    supported = true,
                                                    available = false,
                                                    running = true,
                                                )
                                        )
                                    )
                                else ->
                                    return MockResponse()
                                        .setResponseCode(404)
                                        .setBody("{\"error\":\"Unknown fixture\"}")
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(value)
                    }
                }
            server.start()
            val vault =
                MemoryVault().apply {
                    write(server.url("/").toString(), "cairn_session=fixture; Path=/; Max-Age=3600")
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            var accessRevoked by mutableStateOf(false)
            var chatOpen by mutableStateOf(true)
            compose.setContent {
                val workspace by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                if (workspace.session.authenticated && chatOpen)
                    CairnTheme("light") {
                        Surface(Modifier.fillMaxWidth().height(915.dp)) {
                            ChatScreen(
                                vm,
                                workspace.copy(
                                    usableAgents =
                                        if (accessRevoked) emptyList() else workspace.usableAgents
                                ),
                                chatId,
                                openChat = {},
                            )
                        }
                    }
            }
            try {
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("context-compaction", useUnmergedTree = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                // The compaction shows where it happened, without hiding the request before it.
                val divider = compose.onNodeWithTag("context-compaction", useUnmergedTree = true)
                divider.assertExists()
                compose
                    .onNode(
                        hasContentDescription(
                            "Contexte compacté automatiquement. 168 k → 9 k jetons · Les messages précédents restent visibles"
                        )
                    )
                    .assertExists()
                compose
                    .onAllNodesWithText("Refactorise le module de paiement")
                    .onFirst()
                    .assertExists()
                compose.screenshot("context-compaction", settle = true)

                // The menu holds this conversation's options only, starting with its context.
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose
                    .onNodeWithTag("menu-context")
                    .assertTextEquals("Contexte · 150 k / 200 k · 75 %")
                compose.onNodeWithText("Exécution").assert(isHeading())
                compose.onNodeWithText("Connexion").assertExists()
                compose.onNodeWithText("Nouvelle conversation").assertDoesNotExist()
                compose
                    .onNodeWithText("Détails de la conversation")
                    .performScrollTo()
                    .performClick()
                compose.waitForJourneyText("Contexte : 150 000 sur 200 000 jetons (75 %)")
                compose.onNodeWithText("120 000 jetons lus depuis le cache").assertExists()
                compose.onNodeWithText("Mesuré sur la dernière requête du modèle").assertExists()
                compose.screenshot("context-details", settle = true)
                compose
                    .onNodeWithContentDescription("Fermer Détails de la conversation")
                    .performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Mesuré sur la dernière requête du modèle")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                // Compaction starts from the conversation's options directly.
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose
                    .onNodeWithText("Compacter")
                    .performScrollTo()
                    .assertIsEnabled()
                    .performClick()
                compose.waitForJourneyText("Compacter le contexte de l’agent ?")
                compose.screenshot("context-compaction-confirm", settle = true) {
                    onNode(isDialog())
                }
                assertTrue(calls.none { it.second.endsWith("/compact") })
                compose.onNodeWithText("Confirmer").performClick()
                compose.waitUntil(10000) { calls.any { it.second.endsWith("/compact") } }
                assertEquals(
                    "POST" to "/api/installations/fixture/api/chats/$chatId/compact",
                    calls.single { it.second.endsWith("/compact") },
                )
                // Compaction is never sent as a chat message.
                assertTrue(calls.none { it.second.endsWith("/messages") })

                // Renaming sends the trimmed title with the revision it was read at.
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithContentDescription("Renommer").performClick()
                compose.waitForJourneyText("Renommer la conversation")
                // The compact request may still be finishing after the server saw the POST.
                // Wait for the editable field before checking the unchanged title.
                compose.waitUntil(10000) {
                    compose
                        .onAllNodes(hasTestTag("rename-title") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose
                    .onNodeWithText("Cairn ne renommera plus cette conversation automatiquement.")
                    .assertExists()
                compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
                // A longer title stays in the field and says why it cannot be saved.
                compose.onNodeWithTag("rename-title").performTextReplacement("é".repeat(91))
                compose.waitForJourneyText("90 caractères au plus (91 actuellement).")
                compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
                // A title that changed meanwhile, found when saving, is named before saving
                // replaces it.
                serverTitle.set("Titre automatique")
                compose.onNodeWithTag("rename-title").performTextReplacement("Notes 0.53")
                compose.onNodeWithText("Enregistrer").assertIsEnabled().performClick()
                compose.waitForJourneyText(
                    "Le titre est devenu « Titre automatique » entre-temps ; enregistrer le remplace."
                )
                assertTrue(renames.isEmpty())
                // Saving follows the current title, so the new title itself is nothing to save.
                compose.onNodeWithTag("rename-title").performTextReplacement("Titre automatique")
                compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
                compose.onNodeWithTag("rename-title").performTextReplacement("Notes 0.53")
                compose.onNodeWithText("Enregistrer").assertIsEnabled().performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Renommer la conversation")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                assertEquals(1, renames.size)
                assertRename(0, "Notes 0.53")
                serverTitle.set(null)
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithContentDescription("Renommer").performClick()
                compose.waitForJourneyText("Renommer la conversation")
                // A rename refused again after reading the conversation once more is reported, and
                // its error does not follow the sheet once closed.
                rejectRenames.set(true)
                compose.onNodeWithTag("rename-title").performTextReplacement("Titre concurrent")
                compose.onNodeWithText("Enregistrer").assertIsEnabled().performClick()
                compose.waitForJourneyText("This conversation changed. Reload before renaming.")
                assertEquals(3, renames.size)
                assertRename(1, "Titre concurrent")
                assertRename(2, "Titre concurrent")
                rejectRenames.set(false)
                compose.onNodeWithText("Annuler").performClick()
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithContentDescription("Renommer").performClick()
                compose.waitForJourneyText("Renommer la conversation")
                compose
                    .onAllNodesWithText("This conversation changed. Reload before renaming.")
                    .assertCountEquals(0)
                compose.onNodeWithTag("rename-title").performTextReplacement("  Notes de version  ")
                compose.onNodeWithText("Enregistrer").assertIsEnabled().performClick()
                // The save reads the conversation first; the sheet closes once the rename is done.
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Renommer la conversation")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                assertEquals(4, renames.size)
                assertRename(3, "Notes de version")

                // Revoking access retires an open directing confirmation without sending it.
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose
                    .onNodeWithText("Compacter")
                    .performScrollTo()
                    .assertIsEnabled()
                    .performClick()
                compose.waitForJourneyText("Compacter le contexte de l’agent ?")
                compose.runOnIdle { accessRevoked = true }
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Compacter le contexte de l’agent ?")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                assertEquals(1, calls.count { it.second.endsWith("/compact") })

                // Read-only members can still rename, but the menu cannot start compaction.
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithText("Compacter").assertDoesNotExist()
                compose.onNodeWithContentDescription("Renommer").assertIsEnabled().performClick()
                compose.waitForJourneyText("Renommer la conversation")
                compose.onNodeWithTag("rename-title").performTextReplacement("Titre du membre")
                compose.onNodeWithText("Enregistrer").assertIsEnabled().performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Renommer la conversation")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                assertEquals(5, renames.size)
                assertRename(4, "Titre du membre")
                assertEquals(1, calls.count { it.second.endsWith("/compact") })

                // A chat purged by another client may first be observed as a 404.
                compose.runOnIdle { accessRevoked = false }
                compose
                    .onNode(hasSetTextAction())
                    .performClick()
                    .performTextInput("Brouillon de la conversation")
                compose.runOnIdle {
                    assertEquals("Brouillon de la conversation", vm.chatDrafts[chatId]?.text)
                    deleted.set(true)
                }
                compose.waitUntil(10000) { !vm.chatDrafts.containsKey(chatId) }
                compose.runOnIdle { chatOpen = false }
                compose.waitForIdle()
                compose.runOnIdle { assertFalse(vm.chatDrafts.containsKey(chatId)) }
            } finally {
                vm.api.closeStreams()
            }
        }
    }
}
