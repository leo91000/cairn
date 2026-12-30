package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.CodingAgentSwitch
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*

abstract class ChatProviderCases {
    @get:Rule val compose = createComposeRule()

    @Composable
    private fun ProviderChat(
        vm: CairnViewModel,
        server: MockWebServer,
        openConnections: () -> Unit = {},
        create: () -> Unit = {},
    ) {
        val state by vm.state.collectAsStateWithLifecycle()
        LaunchedEffect(Unit) {
            vm.state.first { it.ready }
            if (!vm.state.value.session.authenticated) vm.connect(server.url("/").toString())
        }
        CairnTheme {
            if (state.session.authenticated)
                ChatScreen(
                    vm,
                    state,
                    "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    openChat = {},
                    openConnections = openConnections,
                    create = create,
                )
        }
    }

    private fun clickSend(timeoutMillis: Long) {
        compose.waitUntil(timeoutMillis) {
            compose
                .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithTag("conversation-send").performClick()
    }

    @Test
    fun queuedConversationShowsReconnectActionInsteadOfWorking() {
        MockWebServer().use { server ->
            val agent = mainAgentFixture("Agent principal").copy(provider = "claude")
            val execution =
                ConversationExecution(
                    chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    status = "queued",
                    snapshot =
                        Snapshot(
                            agent = agent,
                            task =
                                build.cairn.contracts.ConversationTaskSnapshot(
                                    agentId = build.cairn.app.data.MAIN_AGENT_ID,
                                    id = "00000000-0000-4000-8000-000000000003",
                                    name = "Fixture",
                                    prompt = "Fixture",
                                ),
                        ),
                    accountWaitReason =
                        "Reconnect your Claude Code account in Connections to continue.",
                    accountRequired = "claude",
                    chatExecution = ChatExecution(messageId = "message"),
                )
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Conversation en attente",
                    execution = execution,
                    messages =
                        listOf(
                            ChatMessage(
                                id = "message",
                                text = "Améliore cette interface",
                                status = "sending",
                            )
                        ),
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (path.endsWith("/model-availability"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody("""{"connected":true}""")
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        ) {
                            val frame =
                                "event: batch\nid: 0\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), LiveState(chat = chat, execution = execution), true, false))}\n\n"
                            return throttledFrameResponse(frame)
                        }
                        val body =
                            when (path) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(agent))
                                    )
                                "/api/installations/fixture/api/claude/models" ->
                                    """{"connected":true,"models":[]}"""
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse().setBody(body)
                    }
                }
            server.start()
            var openedConnections = false
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                ProviderChat(vm, server, openConnections = { openedConnections = true })
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Compte Claude Code requis", substring = false)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithText("Compte Claude Code requis", substring = false)
                .assertIsDisplayed()
            compose.onNodeWithText("En attente d’un compte Claude Code").assertIsDisplayed()
            compose.onNodeWithText("Améliore cette interface").assertIsDisplayed()
            compose.onNodeWithTag("agent-working").assertDoesNotExist()
            compose.onNodeWithText("Démarrage de l’agent…").assertDoesNotExist()
            compose.onNodeWithText("Ouvrir les connexions").performClick()
            compose.runOnIdle { assertTrue(openedConnections) }
        }
    }

    @Test
    fun chatProviderSurvivesRecreationAndResetsIncompatibleModelBeforeSending() {
        MockWebServer().use { server ->
            val sent = CopyOnWriteArrayList<JsonObject>()
            val agent =
                mainAgentFixture("Agent principal")
                    .copy(model = "fixture-deep", reasoning = "ultra")
            val execution = succeededExecutionFixture(agent)
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Contexte conservé",
                    agentName = agent.name,
                    execution = execution,
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (path.endsWith("/model-availability"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody("""{"connected":true}""")
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        ) {
                            val frame =
                                "event: batch\nid: 0\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), LiveState(chat = chat, execution = execution), true, false))}\n\n"
                            return throttledFrameResponse(frame)
                        }
                        val body =
                            when (path) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(agent))
                                    )
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/messages" -> {
                                    sent +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    wireJson.encodeToString(
                                        ChatMessage(
                                            id = sent.last().getValue("id").jsonPrimitive.content
                                        )
                                    )
                                }
                                "/api/installations/fixture/api/codex/models" ->
                                    """{"connected":true,"models":[{"model":"fixture-deep","displayName":"Deep thinker","supportedReasoningEfforts":[{"reasoningEffort":"ultra"}]}]}"""
                                "/api/installations/fixture/api/claude/models" ->
                                    """{"connected":true,"models":[{"model":"opus[1m]","displayName":"Opus 1M","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]}"""
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse().setBody(body)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            val restoration = StateRestorationTester(compose)
            restoration.setContent { ProviderChat(vm, server) }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Deep thinker", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            // Agent, model and effort share a single menu.
            compose.onNodeWithTag("model-picker").performClick()
            compose.onNodeWithText("Codex").assertIsSelected()
            val enabledClaude = hasText("Claude Code") and isEnabled()
            compose.waitUntil(10000) {
                compose.onAllNodes(enabledClaude).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(enabledClaude).performClick()
            compose.onNodeWithText("Claude Code").assertIsSelected()
            compose.onNodeWithText("Deep thinker", substring = true).assertDoesNotExist()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Opus 1M", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithText(
                    "Au prochain message, Claude Code reprend le contexte et les fichiers."
                )
                .assertExists()
            compose.onNodeWithText("Terminé").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("model-settings-sheet").fetchSemanticsNodes().isEmpty()
            }
            compose
                .onNodeWithTag("model-picker")
                .assert(hasContentDescription("Claude Code", substring = true))
            compose
                .onNode(hasSetTextAction())
                .performTextInput("Continue les modifications existantes")
            restoration.emulateSavedInstanceStateRestore()
            compose
                .onNodeWithTag("model-picker")
                .assert(hasContentDescription("Claude Code · Opus 1M", substring = true))
            clickSend(15000)
            compose.waitUntil(10000) { sent.size == 1 }
            assertEquals("claude", sent[0]["provider"]?.jsonPrimitive?.content)
            assertEquals(
                "Continue les modifications existantes",
                sent[0]["text"]?.jsonPrimitive?.content,
            )
            assertEquals("", sent[0]["model"]?.jsonPrimitive?.content)
            assertEquals("", sent[0]["reasoning"]?.jsonPrimitive?.content)
            assertEquals("queue", sent[0]["mode"]?.jsonPrimitive?.content)
            compose.waitUntil(10000) {
                val field =
                    compose.onAllNodes(hasSetTextAction()).fetchSemanticsNodes().singleOrNull()
                field != null &&
                    field.config[androidx.compose.ui.semantics.SemanticsProperties.EditableText]
                        .text
                        .isEmpty()
            }
            compose.onNodeWithTag("model-picker").performClick()
            compose.onNodeWithText("Codex", substring = false).performClick()
            compose.onNodeWithText("Terminé").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("model-settings-sheet").fetchSemanticsNodes().isEmpty()
            }
            compose.onNode(hasSetTextAction()).performTextInput("Reviens à Codex")
            clickSend(15000)
            compose.waitUntil(10000) { sent.size == 2 }
            assertEquals("codex", sent[1]["provider"]?.jsonPrimitive?.content)
            assertNotEquals(sent[0]["id"], sent[1]["id"])
        }
    }

    @Test
    fun openCodeConversationKeepsItsInheritedSelectionAcrossRecreation() {
        withModelConversation { sent, _, restoration, _ ->
            compose
                .onNodeWithTag("model-picker")
                .assert(hasContentDescription("DeepSeek · effort élevé", substring = true))
            restoration.emulateSavedInstanceStateRestore()
            // Recreation reconnects the live conversation asynchronously. Wait for
            // its persisted settings, rather than asserting the initial agent fallback.
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("DeepSeek · effort élevé", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithTag("model-picker")
                .assert(hasContentDescription("DeepSeek · effort élevé", substring = true))
            compose.onNodeWithTag("model-picker").performClick()
            compose.onNodeWithText("Défaut conversation").assertExists()
            compose.onNodeWithText("Modèles de vos connexions").assertExists()
            compose.onNodeWithText("Terminé").performClick()
            compose.onNode(hasSetTextAction()).performTextInput("Continue avec le même modèle")
            clickSend(10000)
            compose.waitUntil(10000) { sent.isNotEmpty() }
            assertEquals("opencode", sent[0]["provider"]?.jsonPrimitive?.content)
            // Resolve the displayed defaults at launch, after any configuration save.
            assertEquals("", sent[0]["model"]?.jsonPrimitive?.content)
            assertEquals("", sent[0]["reasoning"]?.jsonPrimitive?.content)
        }
    }

    @Test
    fun aConversationOnItsFallbackReturnsToTheFirstModel() {
        val first =
            build.cairn.contracts.ChatFallback(
                at = 1,
                provider = "codex",
                model = "gpt-6-sol",
                reasoning = "high",
                speed = "",
                reason = "usage",
            )
        withModelConversation(fallback = first) { sent, _, _, _ ->
            compose.onNodeWithText("Suite sur OpenCode").assertIsDisplayed()
            compose.onNodeWithText("Codex a atteint sa limite d’utilisation.").assertIsDisplayed()
            compose.onNodeWithContentDescription("Revenir à Codex").performClick()
            compose.onNodeWithText("Votre prochain message revient à Codex.").assertIsDisplayed()
            compose.onNodeWithContentDescription("Revenir à Codex").assertDoesNotExist()
            compose.onNode(hasSetTextAction()).assertIsFocused().performTextInput("Reprends")
            clickSend(10000)
            compose.waitUntil(10000) { sent.isNotEmpty() }
            fun sent(key: String) = sent[0][key]?.jsonPrimitive?.content
            assertEquals("codex", sent("provider"))
            assertEquals("gpt-6-sol", sent("model"))
            assertEquals("high", sent("reasoning"))
            // Left empty, the speed would come from the fallback.
            assertEquals("standard", sent("speed"))
        }
    }

    @Test
    fun movingToTheFallbackKeepsAnotherModelChosenForTheNextMessage() {
        val chosen = CountDownLatch(1)
        val reads = AtomicInteger()
        withModelConversation(
            codingAgent = {
                // The first answer finds a model already chosen for the next message.
                chosen.await(20, TimeUnit.SECONDS)
                reads.incrementAndGet()
                """{"turnId":"turn","provider":"opencode","choices":[],"switching":{"provider":"claude","error":null,"automatic":true}}"""
            }
        ) { _, _, _, _ ->
            compose.onNodeWithText("Passage au modèle de secours…").assertIsDisplayed()
            compose.onNodeWithText("Arrêt demandé", substring = true).assertDoesNotExist()
            compose.onNodeWithTag("model-picker").performClick()
            compose.onNodeWithText("GPT 5.6 Luna", substring = true).performClick()
            compose.onNodeWithText("Terminé").performClick()
            chosen.countDown()
            compose.waitUntil(10000) { reads.get() >= 2 }
            compose
                .onNodeWithTag("model-picker")
                .assert(hasContentDescription("GPT 5.6 Luna", substring = true))
        }
    }

    @Test
    fun openCodePrivacyRefusalOffersRetrySettingsAndANewConversation() {
        withModelConversation("OpenCode Go requires Global regions for this model.") {
            _,
            retries,
            _,
            created ->
            compose.onNodeWithText("Ce modèle nécessite un réglage Privacy").assertIsDisplayed()
            compose.onNodeWithText("Réglages OpenCode").assertExists()
            compose.onNodeWithText("Réessayer la réponse").performClick()
            compose.waitUntil(10000) { retries.isNotEmpty() }
            assertEquals(false, retries[0]["paused"]?.jsonPrimitive?.boolean)
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasText("Nouvelle conversation") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Nouvelle conversation", substring = false).performClick()
            compose.runOnIdle { assertTrue(created.value) }
            compose.onNodeWithContentDescription("Masquer l’erreur").performClick()
            compose.onNodeWithText("Ce modèle nécessite un réglage Privacy").assertDoesNotExist()
        }
    }

    @Test
    fun acpRunningConversationQueuesAndDoesNotOfferEngineOrInstanceSwitches() {
        withModelConversation(acpRunning = true) { sent, _, _, _ ->
            compose.onNodeWithTag("model-picker").performClick()
            compose.onNodeWithText("Codex").assertDoesNotExist()
            compose.onNodeWithText("Personal Fast").assertDoesNotExist()
            compose.onNodeWithText("Work Pro").assertExists()
            compose.onNodeWithText("Terminé").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("model-settings-sheet").fetchSemanticsNodes().isEmpty()
            }
            compose.onNode(hasSetTextAction()).performTextInput("Continue")
            compose.onNodeWithContentDescription("Envoyer maintenant").assertDoesNotExist()
            compose.onNodeWithContentDescription("Ajouter à la file").assertExists()
            clickSend(10000)
            compose.waitUntil(10000) { sent.isNotEmpty() }
            assertEquals("acp", sent.single()["provider"]?.jsonPrimitive?.content)
            assertEquals("queue", sent.single()["mode"]?.jsonPrimitive?.content)
        }
    }

    private fun withModelConversation(
        error: String? = null,
        fallback: build.cairn.contracts.ChatFallback? = null,
        codingAgent: (() -> String)? = null,
        acpRunning: Boolean = false,
        exercise:
            (
                List<JsonObject>,
                List<JsonObject>,
                StateRestorationTester,
                MutableState<Boolean>,
            ) -> Unit,
    ) {
        MockWebServer().use { server ->
            val sent = CopyOnWriteArrayList<JsonObject>()
            val retries = CopyOnWriteArrayList<JsonObject>()
            val agent =
                mainAgentFixture("Agent principal")
                    .copy(model = "fixture-deep", reasoning = "ultra")
            val execution =
                ConversationExecution(
                    chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    status =
                        when {
                            acpRunning -> "running"
                            codingAgent != null -> "queued"
                            error == null -> "succeeded"
                            else -> "failed"
                        },
                    cancelRequestedAt = if (codingAgent != null) 1 else null,
                    error = error,
                    snapshot =
                        Snapshot(
                            agent =
                                if (acpRunning)
                                    agent.copy(provider = ACP, model = "work/fast", reasoning = "")
                                else
                                    agent.copy(
                                        provider = "opencode",
                                        model = "auto/deepseek-v4-1-flash",
                                        reasoning = "high",
                                    ),
                            task =
                                build.cairn.contracts.ConversationTaskSnapshot(
                                    agentId = build.cairn.app.data.MAIN_AGENT_ID,
                                    id = "00000000-0000-4000-8000-000000000003",
                                    name = "Fixture",
                                    prompt = "Fixture",
                                ),
                        ),
                )
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Contexte conservé",
                    execution = execution,
                    fallback = fallback,
                    codingAgentSwitch =
                        codingAgent?.let {
                            CodingAgentSwitch(provider = "claude", automatic = true)
                        },
                    paused = error != null,
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (path.endsWith("/model-availability"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody("""{"connected":true}""")
                        if (codingAgent != null && path.endsWith("/coding-agent"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(codingAgent())
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        ) {
                            val frame =
                                "event: batch\nid: 0\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), LiveState(chat = chat, execution = execution), true, false))}\n\n"
                            return throttledFrameResponse(frame)
                        }
                        val body =
                            when (path) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(agent))
                                    )
                                "/api/installations/fixture/api/acp/models" ->
                                    """{"connected":true,"models":[{"model":"work/fast","displayName":"Work Fast"},{"model":"personal/fast","displayName":"Personal Fast"},{"model":"work/pro","displayName":"Work Pro"}]}"""
                                "/api/installations/fixture/api/opencode/models" ->
                                    """{"connected":true,"models":[{"model":"auto/gpt-5-6-luna","displayName":"GPT 5.6 Luna","isDefault":true},{"model":"auto/deepseek-v4-1-flash","displayName":"DeepSeek","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]}"""
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/messages" -> {
                                    sent +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    wireJson.encodeToString(
                                        ChatMessage(
                                            id = sent.last().getValue("id").jsonPrimitive.content
                                        )
                                    )
                                }
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/pause" -> {
                                    retries +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    wireJson.encodeToString(chat)
                                }
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse().setBody(body)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            val restoration = StateRestorationTester(compose)
            val created = mutableStateOf(false)
            restoration.setContent {
                ProviderChat(vm, server, create = { created.value = true })
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription(
                                if (acpRunning) "Work Fast" else "DeepSeek",
                                substring = true,
                            )
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            exercise(sent, retries, restoration, created)
        }
    }
}
