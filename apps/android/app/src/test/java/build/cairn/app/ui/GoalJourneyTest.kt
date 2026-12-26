package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.ChatGoal
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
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
class GoalJourneyTest {
    @get:Rule val compose = createComposeRule()

    private val chatId = "00000000-0000-4000-8000-000000000099"
    private val calls = CopyOnWriteArrayList<Pair<String, JsonObject>>()

    @org.junit.Before
    fun initializeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.initializeTestWorkManager(
            ApplicationProvider.getApplicationContext<Application>(),
            androidx.work.Configuration.Builder()
                .setExecutor(androidx.work.testing.SynchronousExecutor())
                .build(),
        )
    }

    @org.junit.After
    fun closeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    @Test
    fun `a goal is controlled from its bar and from the composer`() {
        MockWebServer().use { server ->
            val chat =
                Chat(
                    id = chatId,
                    title = "Publication",
                    revision = "r7",
                    agentName = "Cairn",
                    status = "succeeded",
                    provider = "claude",
                    execution = ConversationExecution(chatId = chatId, status = "succeeded"),
                    goal =
                        ChatGoal(
                            createdAt = 1,
                            maxTurns = 50,
                            note = "Il manque une clé",
                            objective = "Publier la version",
                            status = "blocked",
                            turns = 3,
                            updatedAt = 1,
                        ),
                )
            server.dispatcher = dispatcher(chat)
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault().apply {
                        write(
                            server.url("/").toString(),
                            "cairn_session=fixture; Path=/; Max-Age=3600",
                        )
                    },
                    beaconOrigin = "",
                )
            compose.setContent {
                val workspace by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                if (workspace.session.authenticated)
                    CairnTheme("light") {
                        Surface(Modifier.fillMaxWidth().height(915.dp)) {
                            ChatScreen(vm, workspace, chatId, openChat = {})
                        }
                    }
            }
            try {
                waitText("Objectif bloqué")
                compose
                    .onNode(
                        hasText("Publier la version") and hasAnyAncestor(hasTestTag("goal-bar"))
                    )
                    .performClick()
                compose.onNodeWithText("Il manque une clé").assertExists()
                compose.onNodeWithText("3 tours automatiques sur 50").assertExists()
                screenshot("goal-bar")

                compose.onNodeWithContentDescription("Reprendre l’objectif").performClick()
                assertEquals("resume", waitCall("goal", 1)["action"]?.jsonPrimitive?.content)

                // An action typed in the composer is not a message, and leaves it empty.
                write("/goal pause")
                assertEquals("pause", waitCall("goal", 2)["action"]?.jsonPrimitive?.content)
                assertTrue(calls.none { it.first == "messages" })
                // Settling lets the response reach the main thread.
                compose.waitUntil(10000) { compose.runOnIdle { !vm.state.value.busy } }
                compose.waitForIdle()
                assertEquals("", vm.chatDrafts[chatId]?.text)

                write("/goal Publier la suivante")
                val sent = waitCall("messages", 1)
                assertEquals("Publier la suivante", sent["text"]?.jsonPrimitive?.content)
                assertEquals(true, sent["goal"]?.jsonPrimitive?.boolean)
                assertEquals("queue", sent["mode"]?.jsonPrimitive?.content)
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    private fun write(text: String) {
        compose.waitUntil(10000) {
            compose.onAllNodes(hasSetTextAction()).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasSetTextAction()).performClick().performTextReplacement(text)
        compose.waitUntil(10000) {
            compose
                .onAllNodes(hasContentDescription("Envoyer") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithContentDescription("Envoyer").performClick()
    }

    private fun waitCall(endpoint: String, count: Int): JsonObject {
        compose.waitUntil(10000) { calls.count { it.first == endpoint } == count }
        return calls.last { it.first == endpoint }.second
    }

    private fun waitText(text: String) {
        compose.waitUntil(10000) {
            compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun screenshot(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        File(dir).mkdirs()
        compose.onRoot().captureToImage().asAndroidBitmap().let { bitmap ->
            File(dir, "$name.png").outputStream().use {
                bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
            }
        }
    }

    private fun json(value: String) =
        MockResponse().setHeader("Content-Type", "application/json").setBody(value)

    private fun stream(state: LiveState, events: List<ChatEvent> = emptyList()): MockResponse {
        val body =
            "event: batch\nid: ${events.lastOrNull()?.id ?: 0}\ndata: ${wireJson.encodeToString(timelineBatch(events, state, false, false))}\n\n"
        return MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(body + ": keepalive\n\n")
            .throttleBody(
                body.toByteArray().size.toLong(),
                1,
                java.util.concurrent.TimeUnit.SECONDS,
            )
    }

    private fun dispatcher(chat: Chat) =
        object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.path.orEmpty().substringBefore('?')
                val api = "/api/installations/fixture/api"
                if (request.method == "POST" && path.startsWith("$api/chats/$chatId/")) {
                    val body = wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                    val endpoint = path.substringAfterLast('/')
                    calls += endpoint to body
                    if (endpoint == "messages")
                        return json(
                            wireJson.encodeToString(
                                ChatMessage(
                                    id = body["id"]!!.jsonPrimitive.content,
                                    text = body["text"]!!.jsonPrimitive.content,
                                    status = "queued",
                                )
                            )
                        )
                    return json(wireJson.encodeToString(chat))
                }
                return when (path) {
                    "/api/installations" -> json(beaconInstallationsFixture())
                    "/api/account/session" -> json(beaconAccountFixture("csrf-fixture"))
                    "$api/agents" ->
                        json(
                            wireJson.encodeToString(
                                build.cairn.contracts.ListAgentsOutput(listOf(agent))
                            )
                        )
                    "$api/projects" -> json("""{"projects":[]}""")
                    "$api/skills" -> json("[]")
                    "$api/mcps" -> json("""{"mcps":[]}""")
                    "$api/overview" -> json(installationOverviewFixture())
                    "$api/chats/$chatId" -> json(wireJson.encodeToString(chat))
                    "$api/chats/stream" -> stream(LiveState(chats = listOf(chat)))
                    "$api/chats/$chatId/stream" ->
                        stream(LiveState(chat = chat, execution = chat.execution), events)
                    else -> json("""{"error":"Unknown fixture"}""").setResponseCode(404)
                }
            }
        }

    private val events =
        listOf(
            ChatEvent(
                id = 1,
                createdAt = 1789315189000,
                type = "chat.user",
                text = "Publier la version",
            )
        )

    private val agent =
        Agent(
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            revision = "",
            createdAt = 0,
            access =
                AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    projects = null,
                    skills = null,
                    mcps = null,
                ),
            id = MAIN_AGENT_ID,
            name = "Cairn",
        )
}
