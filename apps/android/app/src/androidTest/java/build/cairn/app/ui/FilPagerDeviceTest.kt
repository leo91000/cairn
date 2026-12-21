package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import build.cairn.app.data.*
import build.cairn.app.diagnostics.PerfScreen
import build.cairn.app.diagnostics.Performance
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Real swipes over the middle of the reader keep the current conversation selected. */
@RunWith(AndroidJUnit4::class)
class FilPagerDeviceTest {
    @get:Rule val compose = createComposeRule()

    private val now = System.currentTimeMillis()
    private val main =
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
            name = "Agent principal",
        )
    private val chats =
        listOf(
            Chat(
                id = "a05f5991-ec1e-57a2-a8e5-ec314581a110",
                title = "Revue quotidienne",
                status = "failed",
                agentName = "Agent principal",
                updatedAt = now - 7_000_000,
            ),
            Chat(
                id = "765886cd-efa2-5d30-bdce-99340ee87a3d",
                title = "Choisir la pagination",
                agentName = "Agent principal",
                pendingQuestions = 1,
                updatedAt = now - 60_000,
            ),
            Chat(
                id = "451f26a2-b83b-5559-b07e-9a031e6de7cb",
                title = "Refonte de l’application",
                agentName = "Agent principal",
                status = "running",
                execution =
                    ConversationExecution(
                        chatId = "451f26a2-b83b-5559-b07e-9a031e6de7cb",
                        status = "running",
                        startedAt = now - 14 * 60_000,
                    ),
                updatedAt = now - 120_000,
            ),
        )

    private fun shell(command: String): String =
        InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(command).use {
            android.os.ParcelFileDescriptor.AutoCloseInputStream(it).bufferedReader().readText()
        }

    private fun stream(state: LiveState): MockResponse {
        val frame =
            "event: batch\nid: 1\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), state, true, false))}\n\n"
        return MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(frame + ": keepalive\n\n".repeat(100000))
            .throttleBody(frame.toByteArray().size.toLong(), 1, TimeUnit.SECONDS)
    }

    private fun swipe(from: Int, to: Int) {
        val y =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .resources
                .displayMetrics
                .heightPixels / 2
        val gesture = thread { shell("input swipe $from $y $to $y 300") }
        compose.waitUntil(10000) { !gesture.isAlive }
    }

    private fun waitPage(tag: String) =
        compose.waitUntil(15000) {
            compose.onAllNodes(hasTestTag(tag) and isSelected()).fetchSemanticsNodes().isNotEmpty()
        }

    private fun waitText(value: String) =
        compose.waitUntil(15000) {
            compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty()
        }

    @Test
    fun drawerSwitchesConversationsOnlyOnExplicitSelection() {
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val json = { body: String ->
                            MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(body)
                        }
                        return when {
                            path == "/api/installations" -> json(beaconInstallationsFixture())
                            path == "/api/account/session" -> json(beaconAccountFixture("fixture"))
                            path == "/api/installations/fixture/api/agents" ->
                                json(
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(main))
                                    )
                                )
                            path == "/api/installations/fixture/api/chats/stream" ->
                                stream(LiveState(chats = chats))
                            path.startsWith("/api/installations/fixture/api/chats/") &&
                                path.endsWith("/stream") ->
                                stream(
                                    LiveState(
                                        chat =
                                            chats.first {
                                                path.endsWith("/chats/${it.id}/stream")
                                            }
                                    )
                                )
                            path == "/api/installations/fixture/api/overview" ||
                                path.endsWith("/models") ||
                                path == "/api/installations/fixture/api/accounts" -> json("{}")
                            else ->
                                json(
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                                )
                        }
                    }
                }
            val origin = server.url("/").toString()
            val app = ApplicationProvider.getApplicationContext<Application>()

            val vm = CairnViewModel(app, FilPagerVault(), beaconOrigin = "")
            compose.setContent {
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(origin)
                }
                CairnTheme("light") { CairnApp(vm = vm) }
            }
            try {
                waitText("Revue quotidienne")
                compose.onNodeWithText("Revue quotidienne").performClick()
                waitPage("chat-page:a05f5991-ec1e-57a2-a8e5-ec314581a110")
                compose.runOnIdle { assertEquals(PerfScreen.CHAT, Performance.screen) }
                val metrics =
                    InstrumentationRegistry.getInstrumentation()
                        .targetContext
                        .resources
                        .displayMetrics
                val left = metrics.widthPixels * 35 / 100
                val right = metrics.widthPixels * 65 / 100
                swipe(left, right)
                compose.onNodeWithTag("conversation-list-drawer").assertDoesNotExist()
                swipe(right, left)
                compose.onNodeWithTag("conversation-tools-drawer").assertDoesNotExist()
                waitPage("chat-page:a05f5991-ec1e-57a2-a8e5-ec314581a110")

                swipe((72 * metrics.density).toInt(), right)
                waitText("Choisir la pagination")
                compose.onNodeWithTag("conversation-list-drawer").assertIsDisplayed()
                waitPage("chat-page:a05f5991-ec1e-57a2-a8e5-ec314581a110")
                compose.onNodeWithText("Choisir la pagination").performClick()
                waitPage("chat-page:765886cd-efa2-5d30-bdce-99340ee87a3d")
                compose.runOnIdle { assertEquals(PerfScreen.CHAT, Performance.screen) }
                compose.onNodeWithContentDescription("Conversations").performClick()
                compose.onNodeWithText("Fil").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("fil").fetchSemanticsNodes().isNotEmpty()
                }
                compose.runOnIdle { assertEquals(PerfScreen.FIL, Performance.screen) }
            } finally {
                vm.api.closeStreams()
            }
        }
    }
}

private class FilPagerVault : SessionVault {
    private val values = mutableMapOf<String, String>()

    override fun read(origin: String) = values[origin]

    override fun write(origin: String, cookie: String?) {
        if (cookie == null) values.remove(origin) else values[origin] = cookie
    }
}
