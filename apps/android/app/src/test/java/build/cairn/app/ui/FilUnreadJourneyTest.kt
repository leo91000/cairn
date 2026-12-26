package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.app.initializeSynchronousWorkManager
import java.util.Collections
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Finished work stays under unread until it is read, then moves to recent for every device. The
 * same journey also renders review captures using Robolectric native graphics.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class FilUnreadJourneyTest {
    @get:Rule val compose = createComposeRule()

    private val now = System.currentTimeMillis()
    private val main = mainAgentFixture("Rédacteur")
    private val chats =
        listOf(
            Chat(
                id = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                title = "Rédiger le changelog 0.53",
                agentName = "Rédacteur",
                status = "succeeded",
                updatedAt = now - 4 * 60_000,
                finishedAt = now - 3 * 60_000,
                provider = "claude",
                unread = true,
                preview =
                    "Le changelog est prêt : 12 corrections, 3 nouveautés. J’ai ouvert la PR #184.",
            ),
            Chat(
                id = "765886cd-efa2-5d30-bdce-99340ee87a3d",
                title = "Choisir la pagination",
                agentName = "Rédacteur",
                pendingQuestions = 1,
                unread = true,
                updatedAt = now - 60_000,
                provider = "claude",
            ),
            Chat(
                id = "348988cc-0279-5ed4-801b-ac44d6987c6e",
                title = "Notes de version hebdomadaires",
                agentName = "Rédacteur",
                status = "succeeded",
                updatedAt = now - 20 * 60_000,
                finishedAt = now - 20 * 60_000,
                unread = true,
                preview = "Trois nouveautés cette semaine.",
            ),
            Chat(
                id = "7e0552ad-fde3-5785-a37c-8bc7e408e409",
                title = "Relecture du guide d’installation",
                agentName = "Rédacteur",
                status = "succeeded",
                updatedAt = now - 86_400_000,
                finishedAt = now - 86_400_000,
                provider = "codex",
            ),
        )

    private fun json(body: String) =
        MockResponse().setHeader("Content-Type", "application/json").setBody(body)

    private fun filFixture(path: String): MockResponse? =
        when {
            path == "/api/installations/fixture/api/agents" ->
                json(wireJson.encodeToString(build.cairn.contracts.ListAgentsOutput(listOf(main))))
            path == "/api/installations/fixture/api/overview" ||
                path.endsWith("/models") ||
                path == "/api/installations/fixture/api/accounts" -> json("{}")
            else -> null
        }

    private fun mountLightFil(server: MockWebServer): CairnViewModel {
        val origin = server.url("/").toString()
        val app = ApplicationProvider.getApplicationContext<Application>()
        val vm = CairnViewModel(app, MemoryVault(), beaconOrigin = "")
        compose.setContent {
            LaunchedEffect(Unit) {
                vm.state.first { it.ready }
                vm.connect(origin)
            }
            CairnTheme("light") { CairnApp(vm = vm) }
        }
        return vm
    }

    @org.junit.Before
    fun prepare() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @org.junit.After
    fun finish() = androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()

    private fun hold(title: String) {
        compose.onNodeWithText(title).performTouchInput { longClick() }
        compose.waitUntil(10000) {
            compose.onAllNodesWithTag("fil-actions").fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun `finished work stays under unread until read and then moves to recent`() {
        val reads = Collections.synchronizedList(mutableListOf<String>())
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        filFixture(path)?.let {
                            return it
                        }
                        return when {
                            path == "/api/installations" -> json(beaconInstallationsFixture())
                            path == "/api/account/session" -> json(beaconAccountFixture("fixture"))
                            path == "/api/installations/fixture/api/chats/stream" ->
                                stateBatchResponse(LiveState(chats = chats))
                            path == "/api/installations/fixture/api/reads" -> {
                                reads += request.body.readUtf8()
                                json("{\"read\":1,\"readAt\":1}")
                            }
                            else -> json(emptyCollectionBody(request.requestUrl?.encodedPath))
                        }
                    }
                }
            val origin = server.url("/").toString()
            val app = ApplicationProvider.getApplicationContext<Application>()

            val vm = CairnViewModel(app, MemoryVault(), beaconOrigin = "")
            var theme by mutableStateOf("dark")
            compose.setContent {
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(origin)
                }
                CairnTheme(theme) { CairnApp(vm = vm) }
            }
            try {
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithTag("fil-section-unread")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Le changelog est prêt", substring = true).assertExists()
                compose.onNodeWithTag("fil-section-unread").assertTextContains("2")
                compose.screenshot("fil-unread-dark", settle = true)
                theme = "light"
                compose.screenshot("fil-unread-light", settle = true)
                theme = "dark"
                hold("Rédiger le changelog 0.53")
                compose.onNodeWithText("Marquer comme lue").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    reads.isNotEmpty()
                }
                assertEquals(
                    "{\"items\":[{\"finishedAt\":${chats.first().finishedAt},\"target\":{\"kind\":\"chat\",\"chatId\":\"${chats.first().id}\"}}]}",
                    reads.first(),
                )
                compose.onNodeWithText("Rédiger le changelog 0.53").assertDoesNotExist()
                compose.onNodeWithTag("fil-section-unread").assertTextContains("1")
                compose.onNodeWithTag("fil-section-recent").performClick()
                compose.onNodeWithText("Rédiger le changelog 0.53").assertExists()
                hold("Rédiger le changelog 0.53")
                compose.onNodeWithText("Marquer comme lue").assertDoesNotExist()
                compose.onNodeWithText("Reporter jusqu’à…").assertExists()
                compose
                    .onNode(SemanticsMatcher.keyIsDefined(SemanticsActions.Dismiss))
                    .performSemanticsAction(SemanticsActions.Dismiss)
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("fil-actions").fetchSemanticsNodes().isEmpty()
                }
                compose.onNodeWithText("Répondre").assertExists()
                compose.onNodeWithTag("read-all-unread").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    reads.size == 2
                }
                assertEquals(
                    "{\"items\":[{\"finishedAt\":${chats[2].finishedAt},\"target\":{\"kind\":\"chat\",\"chatId\":\"348988cc-0279-5ed4-801b-ac44d6987c6e\"}}]}",
                    reads[1],
                )
                compose.onNodeWithTag("fil-section-unread").assertDoesNotExist()
                compose.onNodeWithText("Répondre").assertExists()
                compose.onNodeWithText("Notes de version hebdomadaires").assertExists()
                // Unread items waiting for the user keep their own bulk-read action.
                compose.onNodeWithTag("read-all-needs_you").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    reads.size == 3
                }
                assertEquals(
                    "{\"items\":[{\"finishedAt\":${chats[1].updatedAt},\"target\":{\"kind\":\"chat\",\"chatId\":\"${chats[1].id}\"}}]}",
                    reads[2],
                )
                compose.onNodeWithTag("read-all-needs_you").assertDoesNotExist()
                compose.screenshot("fil-read-dark", settle = true)
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun `bulk read survives partial failure and resets for another account`() {
        val reads = Collections.synchronizedList(mutableListOf<String>())
        val account = java.util.concurrent.atomic.AtomicReference("fixture-account")
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val response =
                            when {
                                path == "/api/account/session" ->
                                    beaconAccountFixture("fixture")
                                        .replace("fixture-account", account.get())
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path.endsWith("/reads") -> {
                                    reads += request.body.readUtf8()
                                    if (reads.size == 2)
                                        return MockResponse()
                                            .setResponseCode(503)
                                            .setBody("{\"error\":\"Offline\"}")
                                    "{\"read\":1,\"readAt\":1}"
                                }
                                path.endsWith("/overview") -> installationOverviewFixture()
                                path.endsWith("/models") -> """{"connected":true,"models":[]}"""
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(response)
                    }
                }
            val origin = server.url("/").toString()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(origin)
                }
                CairnTheme { androidx.compose.material3.Text("Read state test") }
            }
            fun waitFor(condition: () -> Boolean) =
                compose.waitUntil(20000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    condition()
                }
            try {
                waitFor { vm.state.value.installation != null && !vm.state.value.busy }
                compose.runOnIdle {
                    vm.markRead(
                        (0..200).map { "chat:${java.util.UUID(0, it.toLong())}" to (now - 1000) }
                    )
                }
                waitFor { reads.size == 2 && vm.state.value.error == "Offline" }
                val batches = reads.map {
                    wireJson.parseToJsonElement(it).jsonObject["items"]!!.jsonArray
                }
                assertEquals(listOf(200, 1), batches.map { it.size })
                compose.runOnIdle {
                    assertEquals(200, vm.localReads.size)
                    assertEquals(null, vm.localReads["chat:${java.util.UUID(0, 200)}"])
                    vm.report(ApiException(401, "Expired"))
                    assertEquals(0, vm.localReads.size)
                }
                account.set("member")
                compose.runOnIdle { vm.perform { connect(origin) } }
                waitFor { vm.state.value.session.account?.id == "member" && !vm.state.value.busy }
                val first = "chat:${java.util.UUID(0, 0)}"
                compose.runOnIdle { vm.markRead(listOf(first to (now - 1000))) }
                waitFor { reads.size == 3 }
                compose.runOnIdle { assertEquals(now - 1000, vm.localReads[first]) }
                val deadline = now + 60_000
                compose.runOnIdle {
                    vm.markRead(listOf(first to (now - 1000)), snoozedUntil = deadline)
                }
                waitFor { reads.size == 4 }
                val ordinary =
                    wireJson
                        .parseToJsonElement(reads[2])
                        .jsonObject["items"]!!
                        .jsonArray[0]
                        .jsonObject
                val explicit =
                    wireJson
                        .parseToJsonElement(reads[3])
                        .jsonObject["items"]!!
                        .jsonArray[0]
                        .jsonObject
                assertEquals(null, ordinary["snoozedUntil"])
                assertEquals(deadline.toString(), explicit["snoozedUntil"].toString())
                assertEquals(ordinary, explicit - "snoozedUntil")
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun `opening a conversation waits for its output before marking it read`() {
        val release = java.util.concurrent.CountDownLatch(1)
        val started = java.util.concurrent.atomic.AtomicBoolean(false)
        val reads = Collections.synchronizedList(mutableListOf<String>())
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (path.endsWith("/chats/a2b21257-b699-5665-82a6-6ee68c85fe62/stream")) {
                            started.set(true)
                            check(release.await(20, TimeUnit.SECONDS))
                            val execution =
                                ConversationExecution(
                                    chatId = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                                    status = "succeeded",
                                    finishedAt = chats.first().finishedAt,
                                )
                            return stateBatchResponse(
                                LiveState(chat = chats.first().copy(execution = execution))
                            )
                        }
                        if (path.endsWith("/chats/stream"))
                            return stateBatchResponse(LiveState(chats = chats))
                        val response =
                            when {
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path.endsWith("/reads") -> {
                                    reads += request.body.readUtf8()
                                    "{\"read\":1,\"readAt\":1}"
                                }
                                path.endsWith("/overview") -> installationOverviewFixture()
                                path.endsWith("/models") -> """{"connected":true,"models":[]}"""
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(response)
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsState()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.installation != null)
                        ChatScreen(
                            vm,
                            state,
                            "a2b21257-b699-5665-82a6-6ee68c85fe62",
                            openChat = {},
                        )
                }
            }
            try {
                compose.waitUntil(20000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    started.get()
                }
                // The list can arrive before the first snapshot. Its rows must not mark a chat
                // read.
                compose.onNodeWithContentDescription("Conversations").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText(chats[1].title).fetchSemanticsNodes().isNotEmpty()
                }
                compose.closeDrawer("conversation-list-drawer")
                compose.waitForIdle()
                assertEquals(0, reads.size)
                release.countDown()
                compose.waitUntil(20000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    reads.isNotEmpty()
                }
                assertEquals(
                    "{\"items\":[{\"finishedAt\":${chats.first().finishedAt},\"target\":{\"kind\":\"chat\",\"chatId\":\"${chats.first().id}\"}}]}",
                    reads.first(),
                )
            } finally {
                release.countDown()
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun `drawer still offers locally read results before the stream echoes them`() {
        val unreadResult =
            Chat(
                id = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                title = "Résultat terminé",
                agentName = "Rédacteur",
                status = "succeeded",
                updatedAt = now - 60_000,
                finishedAt = now - 60_000,
                unread = true,
            )
        val runningChat =
            Chat(
                id = "451f26a2-b83b-5559-b07e-9a031e6de7cb",
                title = "Travail en cours",
                agentName = "Rédacteur",
                status = "running",
                updatedAt = now - 120_000,
            )
        val streamChats = listOf(unreadResult, runningChat)
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        filFixture(path)?.let {
                            return it
                        }
                        return when {
                            path == "/api/installations" -> json(beaconInstallationsFixture())
                            path == "/api/account/session" -> json(beaconAccountFixture("fixture"))
                            path == "/api/installations/fixture/api/chats/stream" ->
                                stateBatchResponse(LiveState(chats = streamChats))
                            path.startsWith("/api/installations/fixture/api/chats/") &&
                                path.endsWith("/stream") ->
                                stateBatchResponse(
                                    LiveState(
                                        chat =
                                            streamChats.first {
                                                path.endsWith("/chats/${it.id}/stream")
                                            }
                                    )
                                )
                            path == "/api/installations/fixture/api/reads" ->
                                json("{\"read\":1,\"readAt\":1}")
                            else ->
                                json(
                                    when {
                                        path.endsWith("/api/usable-agents") ->
                                            wireJson.encodeToString(
                                                build.cairn.contracts.UsableAgentsOutput(
                                                    listOf(MAIN_AGENT_ID)
                                                )
                                            )
                                        path.endsWith("/api/projects") -> """{"projects":[]}"""
                                        path.endsWith("/api/agents") -> """{"agents":[]}"""
                                        path.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                        else -> "[]"
                                    }
                                )
                        }
                    }
                }
            val vm = mountLightFil(server)
            try {
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithTag("fil-section-unread")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                // Mark the unread result read locally; the mock stream never re-emits unread=false.
                hold("Résultat terminé")
                compose.onNodeWithText("Marquer comme lue").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("fil-section-unread").fetchSemanticsNodes().isEmpty()
                }
                compose.onNodeWithText("Travail en cours").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasTestTag("chat-page:${runningChat.id}") and isSelected())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithContentDescription("Conversations").performClick()
                compose.onNodeWithText("Résultat terminé").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasTestTag("chat-page:${unreadResult.id}") and isSelected())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun `member tapping an account-blocked Fil row opens the conversation instead of Connections`() {
        val blockedChat =
            Chat(
                id = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                title = "Attente Claude membre",
                agentName = "Rédacteur",
                status = "queued",
                accountRequired = "claude",
                accountWaitReason =
                    "Connect a Claude Code account in Connections before running this agent.",
                updatedAt = now - 60_000,
            )
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        filFixture(path)?.let {
                            return it
                        }
                        return when {
                            path == "/api/installations" ->
                                json(
                                    beaconInstallationsFixture()
                                        .replace("\"role\":\"owner\"", "\"role\":\"member\"")
                                )
                            path == "/api/account/session" ->
                                json(
                                    beaconAccountFixture("fixture")
                                        .replace("\"role\":\"owner\"", "\"role\":\"member\"")
                                )
                            path == "/api/installations/fixture/api/chats/stream" ->
                                stateBatchResponse(LiveState(chats = listOf(blockedChat)))
                            path ==
                                "/api/installations/fixture/api/chats/${blockedChat.id}/stream" ->
                                stateBatchResponse(LiveState(chat = blockedChat))
                            else ->
                                json(
                                    when {
                                        path.endsWith("/api/usable-agents") ->
                                            wireJson.encodeToString(
                                                build.cairn.contracts.UsableAgentsOutput(
                                                    listOf(MAIN_AGENT_ID)
                                                )
                                            )
                                        path.endsWith("/api/projects") -> """{"projects":[]}"""
                                        path.endsWith("/api/agents") -> """{"agents":[]}"""
                                        path.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                        else -> "[]"
                                    }
                                )
                        }
                    }
                }
            val vm = mountLightFil(server)
            try {
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithText("Attente Claude membre")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Attente Claude membre").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasTestTag("chat-page:${blockedChat.id}") and isSelected())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose
                    .onNodeWithText("Demandez au propriétaire de reconnecter le compte.")
                    .assertDoesNotExist()
            } finally {
                vm.api.closeStreams()
            }
        }
    }
}
