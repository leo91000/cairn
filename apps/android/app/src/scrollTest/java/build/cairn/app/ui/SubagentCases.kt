package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

/** A conversation whose agent waits for its subagents, on JVM and device. */
abstract class SubagentCases {
    @get:Rule val compose = createComposeRule()

    protected open fun capture(name: String) = Unit

    @Test
    fun workingSubagentsStayInSightAndOpenTheirActivity() = conversation { current ->
        compose.onNodeWithTag("subagent-team").assertExists()
        compose
            .onNode(hasText("2 en cours") and hasAnyAncestor(hasTestTag("subagent-team")))
            .assertExists()
        compose.onNodeWithTag("subagent-bar").assertDoesNotExist()
        compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
        compose.onNodeWithTag("subagent-bar").assertIsDisplayed()
        compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
        // Their steps and messages stay out of the agent's own timeline.
        compose.onAllNodesWithTag("agent-actions").assertCountEquals(0)
        capture("subagent-conversation")

        compose
            .onNodeWithContentDescription("2 sous-agents au travail. Ouvrir leur activité")
            .performClick()
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-sheet").fetchSemanticsNodes().isNotEmpty()
        }
        // The history carries the subagent's latest step only: its steps load as it opens.
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-steps").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Rechercher dans les fichiers").assertIsDisplayed()
        compose.onNodeWithText("Dernier message").assertIsDisplayed()
        capture("subagent-sheet")

        compose.onNodeWithContentDescription("Fermer l’activité du sous-agent").performClick()
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-sheet").fetchSemanticsNodes().isEmpty()
        }

        val activityButton =
            compose.onNodeWithContentDescription("2 sous-agents au travail. Ouvrir leur activité")
        val pressedTop = activityButton.getBoundsInRoot().top
        activityButton.performTouchInput { down(center) }
        current.updateAndGet { chat ->
            chat.copy(
                messages = listOf(ChatMessage(id = "follow-up", text = "Continue comme prévu."))
            )
        }
        compose.waitUntil(10000) {
            compose.onAllNodesWithTag("queued-message").fetchSemanticsNodes().isNotEmpty()
        }
        // The queue changes behind the panel without displacing its button.
        assertEquals(pressedTop, activityButton.getBoundsInRoot().top)
        // The finger jitters where the button was, then lifts.
        activityButton.performTouchInput {
            moveBy(androidx.compose.ui.geometry.Offset(0f, 2f))
            up()
        }
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-sheet").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithContentDescription("Fermer l’activité du sous-agent").performClick()
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-sheet").fetchSemanticsNodes().isEmpty()
        }

        compose.onNodeWithContentDescription("Fermer le panneau").performClick()
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-bar").fetchSemanticsNodes().isEmpty()
        }
        compose.onNodeWithContentDescription("Options de la conversation").performClick()
        compose.onNodeWithText("Plein écran").performClick()
        compose.onNodeWithTag("subagent-bar").assertDoesNotExist()
        compose.onNodeWithTag("agent-working").assertIsDisplayed()
        compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
        compose.onNodeWithTag("subagent-bar").assertIsDisplayed()
        compose.onNodeWithTag("agent-working").assertDoesNotExist()
    }

    @Test
    fun openingADelegatedConversationDismissesItsParentPanel() {
        val opened = AtomicReference<String>()
        val child =
            Chat(id = "bd8d3a56-d149-50fb-add8-e245382bdd5b", title = "Audit", status = "running")
        conversation(delegated = listOf(child), openChat = opened::set) {
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose
                .onNodeWithContentDescription("1 sous-agent au travail. Ouvrir leur activité")
                .performClick()
            compose.waitUntil(5000) { opened.get() == child.id }
            compose.onNodeWithTag("subagent-bar").assertDoesNotExist()
        }
    }

    @Test
    fun opensTheSecondDelegatedConversationFromThePanel() {
        val opened = AtomicReference<String>()
        val first =
            Chat(id = "bd8d3a56-d149-50fb-add8-e245382bdd5b", title = "Audit", status = "running")
        val second = first.copy(id = "b53bca88-7792-4c1b-b0bd-43e733259135", title = "Tests")
        conversation(delegated = listOf(first, second), openChat = opened::set) {
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            val chips = compose.onAllNodesWithTag("subagent-chip")
            chips.assertCountEquals(2)
            chips[1].performScrollTo().performClick()
            compose.waitUntil(5000) { opened.get() == second.id }
            compose.onNodeWithTag("subagent-bar").assertDoesNotExist()
        }
    }

    @Test
    fun workingIndicatorFollowsStatusOnlyUpdates() =
        conversation(withSubagents = false) { current ->
            compose.onNodeWithTag("agent-working").assertIsDisplayed()
            current.updateAndGet { it.copy(execution = it.execution!!.copy(status = "queued")) }
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("agent-working").fetchSemanticsNodes().isEmpty()
            }
            current.updateAndGet { it.copy(execution = it.execution!!.copy(status = "running")) }
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("agent-working").fetchSemanticsNodes().isNotEmpty()
            }
        }

    private fun conversation(
        withSubagents: Boolean = true,
        delegated: List<Chat> = emptyList(),
        openChat: (String) -> Unit = {},
        check: (AtomicReference<Chat>) -> Unit,
    ) {
        MockWebServer().use { server ->
            val now = System.currentTimeMillis()
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Audit des webhooks",
                    agentId = MAIN_AGENT_ID,
                    agentName = "Agent principal",
                    execution =
                        ConversationExecution(
                            chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                            status = "running",
                            startedAt = now - 90_000,
                        ),
                )
            var serial = 0L
            fun event(type: String, at: Long, payload: JsonObject) =
                ChatEvent(
                    id = ++serial,
                    createdAt = now - at,
                    type = type,
                    text = "",
                    payload = (payload)?.let { kotlinx.serialization.json.JsonObject(it) },
                    chatId = chat.id,
                )
            fun item(type: String, at: Long, body: JsonObjectBuilder.() -> Unit) =
                event(type, at, buildJsonObject { put("item", buildJsonObject(body)) })
            fun subagent(name: String, at: Long, prompt: String) =
                item("item.started", at) {
                    put("id", name)
                    put("type", "subagent")
                    put("name", name)
                    put("agent_type", "Explore")
                    put("prompt", prompt)
                    put("status", "in_progress")
                }
            val subagentEvents =
                listOf(
                    event(
                        "chat.user",
                        85_000,
                        buildJsonObject {
                            put("text", "Audite les webhooks et les tests de facturation")
                            put("messageId", "audit")
                        },
                    ),
                    item("item.completed", 80_000) {
                        put("id", "intro")
                        put("type", "agent_message")
                        put("text", "Je lance deux sous-agents en parallèle.")
                    },
                    subagent("Webhooks", 75_000, "Trouve chaque gestionnaire de webhook."),
                    subagent("Tests de facturation", 74_000, "Lance les tests de facturation."),
                    item("item.completed", 60_000) {
                        put("id", "grep")
                        put("type", "command_execution")
                        put("command", "rg -n webhook crates")
                        put("exit_code", 0)
                        put("parent_id", "Webhooks")
                    },
                    item("item.completed", 50_000) {
                        put("id", "note")
                        put("type", "subagent_message")
                        put("text", "Trois gestionnaires trouvés.")
                        put("parent_id", "Webhooks")
                    },
                )
            val events =
                when {
                    delegated.isNotEmpty() ->
                        listOf(subagentEvents.first()) +
                            delegated.map { child ->
                                event(
                                    "chat.delegated",
                                    72000,
                                    buildJsonObject {
                                        put("chatId", child.id)
                                        put("title", child.title)
                                        put("task", "Vérifier la facture")
                                    },
                                )
                            }
                    withSubagents -> subagentEvents
                    else -> emptyList()
                }
            // A subagent's steps, read when the person opens it.
            fun steps(input: build.cairn.contracts.ReadChatActivityInput): List<ChatEvent> =
                events.filter { event ->
                    val parent =
                        (event.payload?.get("item") as? JsonObject)
                            ?.get("parent_id")
                            ?.jsonPrimitive
                            ?.contentOrNull
                    event.id > input.after &&
                        event.id < input.before &&
                        parent != null &&
                        parent in input.parentIds.orEmpty()
                }
            val current = AtomicReference(chat)
            val initial = AtomicBoolean(true)
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        ) {
                            val first = initial.getAndSet(false)
                            val batch =
                                wireJson.encodeToString(
                                    timelineBatch(
                                        if (first) events else emptyList(),
                                        LiveState(chat = current.get()),
                                        first,
                                        false,
                                    )
                                )
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody("event: batch\nid: 1\ndata: $batch\n\n")
                        }

                        val body =
                            when (path) {
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/activity" -> {
                                    val input =
                                        wireJson.decodeFromString<
                                            build.cairn.contracts.ReadChatActivityInput
                                        >(
                                            request.body.readUtf8()
                                        )
                                    val opened = steps(input)
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ChatActivityPage(
                                            events = opened,
                                            hasMore = false,
                                            nextAfter = opened.lastOrNull()?.id ?: input.after,
                                        )
                                    )
                                }
                                "/api/account/session" -> beaconAccountFixture()
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/installations/fixture/api/agents" ->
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
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1" ->
                                    wireJson.encodeToString(chat)
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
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
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    SubagentVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated && delegated.isNotEmpty())
                        ChatPage(
                            vm,
                            state,
                            chat.id,
                            LiveSnapshot(state = LiveState(chats = listOf(chat) + delegated)),
                            openChat = openChat,
                        )
                    else if (state.session.authenticated)
                        ChatScreen(
                            vm,
                            state,
                            "6cc6efab-10af-54c7-a91b-dcff664166a1",
                            openChat = {},
                            back = {},
                        )
                }
            }
            compose.waitUntil(20000) {
                val tag = if (withSubagents) "subagent-team" else "agent-working"
                compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
            }
            try {
                check(current)
            } finally {
                vm.api.closeStreams()
            }
        }
    }
}

private class SubagentVault : SessionVault {
    override fun read(origin: String): String? = null

    override fun write(origin: String, cookie: String?) = Unit
}
