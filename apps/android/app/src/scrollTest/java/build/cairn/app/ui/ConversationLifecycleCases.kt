package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

abstract class ConversationLifecycleCases {
    @get:Rule val compose = createComposeRule()

    protected open fun captureSwipe() = Unit

    @Test fun deletingFromTheListRequiresConfirmationAndIsPermanent() = withConversation(false)

    @Test fun swipeFromFilConfirmsBeforePermanentlyDeleting() = withConversation(true)

    @Test
    fun deletingWorkingConversationFromFilRequiresConfirmation() = withConversation(true, true)

    @Test fun forkingOpensTheNewConversation() = withConversation(false, fork = true)

    @Test fun copyAndForkFromAReply() = withConversation(false, fork = true, fromReply = true)

    private fun messageAction(label: String): SemanticsNodeInteraction {
        compose
            .onNodeWithContentDescription(label, useUnmergedTree = true)
            .assertWidthIsEqualTo(16.dp)
            .assertHeightIsEqualTo(16.dp)

        return compose
            .onNodeWithContentDescription(label)
            .assertWidthIsEqualTo(32.dp)
            .assertHeightIsEqualTo(32.dp)
            .assertTouchWidthIsEqualTo(48.dp)
            .assertTouchHeightIsEqualTo(48.dp)
    }

    private fun withConversation(
        fromFil: Boolean,
        working: Boolean = false,
        fork: Boolean = false,
        fromReply: Boolean = false,
    ) {
        MockWebServer().use { server ->
            val forkId = "00000000-0000-4000-8000-000000000100"
            val opened = CopyOnWriteArrayList<String>()
            val forks = CopyOnWriteArrayList<String>()
            val deleted = AtomicBoolean(false)
            val deletes = CopyOnWriteArrayList<String>()
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Conversation à conserver",
                    agentName = "Agent principal",
                    updatedAt = System.currentTimeMillis(),
                    status = if (working) "running" else "succeeded",
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (path == "/api/installations/fixture/api/chats/stream") {
                            val chats = if (deleted.get()) emptyList() else listOf(chat)
                            val frame =
                                "event: batch\nid: 0\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), LiveState(chats = chats), true, false))}\n\n"
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody(frame)
                        }
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        ) {
                            val current =
                                chat.copy(lifecycle = if (deleted.get()) "deleted" else "active")
                            val entries =
                                if (fork)
                                    listOf(
                                        build.cairn.contracts.TimelineChange.A(
                                            TimelineCard(
                                                id = "message:7",
                                                chatId = chat.id,
                                                position = 7,
                                                source = 9,
                                                revision = 9,
                                                turn = 1,
                                                attempt = 0,
                                                createdAt = 1,
                                                updatedAt = 2,
                                                content =
                                                    build.cairn.contracts.TimelineContent.B(
                                                        itemId = "reply",
                                                        state = "done",
                                                        text = "Une réponse",
                                                    ),
                                            )
                                        )
                                    )
                                else emptyList()
                            val batch =
                                LiveBatch(
                                    emptyList(),
                                    LiveState(chat = current),
                                    true,
                                    false,
                                    entries = entries,
                                )
                            val frame =
                                "event: batch\nid: ${if (fork) 9 else 0}\ndata: ${wireJson.encodeToString(batch)}\n\n"
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody(frame)
                        }
                        if (
                            path == "/api/installations/fixture/api/chats/${chat.id}/fork" &&
                                request.method == "POST"
                        ) {
                            forks += request.body.readUtf8()
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(wireJson.encodeToString(chat.copy(id = forkId)))
                        }
                        val body =
                            when {
                                path ==
                                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1" &&
                                    request.method == "DELETE" -> {
                                    val payload = request.body.readUtf8()
                                    deletes += payload
                                    if (
                                        working &&
                                            wireJson
                                                .parseToJsonElement(payload)
                                                .jsonObject["confirm"]
                                                ?.jsonPrimitive
                                                ?.boolean != true
                                    )
                                        return MockResponse()
                                            .setResponseCode(409)
                                            .setBody("""{"error":"Confirmation requise"}""")
                                    deleted.set(true)
                                    wireJson.encodeToString(chat.copy(lifecycle = "deleted"))
                                }
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(
                                            listOf(
                                                Agent(
                                                    exclusiveNodes = emptyList(),
                                                    plugins = emptyList(),
                                                    revision = "",
                                                    createdAt = 0,
                                                    access =
                                                        AccessPolicy(
                                                            mcpTools =
                                                                build.cairn.contracts.McpTools(
                                                                    emptyMap()
                                                                ),
                                                            projects = null,
                                                            skills = null,
                                                            mcps = null,
                                                        ),
                                                    id = MAIN_AGENT_ID,
                                                    name = "Agent principal",
                                                )
                                            )
                                        )
                                    )
                                path == "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                path.endsWith("/models") -> """{"connected":true,"models":[]}"""
                                else ->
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
                            }
                        return MockResponse().setBody(body)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    LifecycleVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                var selected by remember { mutableStateOf<String?>(null) }
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    if (!vm.state.value.session.authenticated)
                        vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (fromFil) CairnApp(vm = vm)
                    else if (state.session.authenticated) {
                        if (selected == null) {
                            val live = rememberLive(vm, state, "/chats/stream")
                            ConversationList(
                                vm,
                                state,
                                live.state?.chats,
                                null,
                                live.error,
                                open = { selected = it },
                                create = {},
                                navigate = {},
                            )
                        } else
                            ChatScreen(
                                vm,
                                state,
                                selected,
                                openChat = { opened += it },
                                back = { selected = null },
                            )
                    }
                }
            }
            if (fromFil && !working) compose.openRecentFilSection()
            compose.waitUntil(20000) {
                compose.onAllNodesWithText(chat.title).fetchSemanticsNodes().isNotEmpty()
            }
            val row = compose.onNodeWithText(chat.title)
            if (fork) {
                row.performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Copier le message")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                if (fromReply) {
                    messageAction("Copier le message").performClick()
                    messageAction("Message copié")
                    messageAction("Forker à partir de ce message").performClick()
                } else {
                    compose
                        .onNodeWithContentDescription("Panneau de la conversation")
                        .performClick()
                    compose.onNodeWithText("Forker").performScrollTo().performClick()
                }
                val choice = if (fromReply) "Agent · Une réponse" else "Dernier message"
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText(choice).fetchSemanticsNodes().isNotEmpty()
                }
                compose
                    .onNodeWithText("Forker")
                    .assertIsDisplayed()
                    .assertIsEnabled()
                    .performSemanticsAction(SemanticsActions.OnClick)
                compose.waitUntil(10000) {
                    // Let the main looper resume the request after the HTTP response.
                    compose.runOnIdle { opened.isNotEmpty() || vm.state.value.error != null }
                }
                assertEquals(vm.state.value.error, listOf(forkId), opened.toList())
                val input =
                    wireJson.decodeFromString<build.cairn.contracts.ForkChatInput>(forks.single())
                assertEquals(chat.id, input.chatId)
                assertEquals(if (fromReply) 9L else null, input.eventId)
                return
            }
            fun confirmation() =
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Supprimer définitivement ?")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
            // In the list beside a conversation, swiping belongs to the list: holding a row
            // deletes.
            fun deleteByHolding() {
                row.performTouchInput { longClick() }
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText("Supprimer").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("Supprimer").performScrollTo().performClick()
                confirmation()
            }
            if (fromFil) {
                // Swiping right, or releasing a slow drag before the threshold, springs the row
                // back.
                row.performTouchInput { swipeRight() }
                row.performTouchInput {
                    swipe(Offset(width * .9f, centerY), Offset(width * .7f, centerY), 800)
                }
                compose.waitForIdle()
                row.assertIsDisplayed()
                assertTrue("A short drag must not delete", deletes.isEmpty())

                row.performTouchInput { swipeLeft() }
                confirmation()
            } else deleteByHolding()
            assertTrue("No request is sent before confirmation", deletes.isEmpty())
            compose.onNodeWithText("Annuler", substring = false).performClick()
            compose.onNodeWithText(chat.title).assertIsDisplayed()
            assertFalse(deleted.get())
            if (fromFil) {
                compose.onNodeWithText(chat.title).performTouchInput {
                    down(Offset(width * .9f, centerY))
                    moveTo(Offset(width * .3f, centerY))
                }
                compose.waitForIdle()
                captureSwipe()
                row.performTouchInput { up() }
            } else deleteByHolding()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Confirmer").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Confirmer", substring = false).performClick()
            compose.waitUntil(10000) { deletes.size == 1 }
            assertTrue(
                wireJson
                    .parseToJsonElement(deletes.single())
                    .jsonObject
                    .getValue("confirm")
                    .jsonPrimitive
                    .boolean
            )
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Annuler", substring = false)
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            compose.onNodeWithText("Annuler", substring = false).assertDoesNotExist()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText(chat.title).fetchSemanticsNodes().isEmpty()
            }
            if (fromFil) compose.onNodeWithTag("fil").assertIsDisplayed()
            vm.api.closeStreams()
        }
    }
}

private class LifecycleVault : SessionVault {
    private val values = mutableMapOf<String, String>()

    override fun read(origin: String) = values[origin]

    override fun write(origin: String, cookie: String?) {
        if (cookie == null) values.remove(origin) else values[origin] = cookie
    }
}
