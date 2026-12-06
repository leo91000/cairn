package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.File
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
            name = "Rédacteur",
        )
    private val chats =
        listOf(
            Chat(
                id = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                title = "Rédiger le changelog 0.53",
                agentName = "Rédacteur",
                status = "succeeded",
                runId = "done-run",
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

    private fun stream(state: LiveState): MockResponse {
        val frame =
            "event: batch\nid: 1\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), state, true, false))}\n\n"
        return MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(frame + ": keepalive\n\n".repeat(100000))
            .throttleBody(frame.toByteArray().size.toLong(), 1, TimeUnit.SECONDS)
    }

    @org.junit.Before
    fun prepare() {
        androidx.work.testing.WorkManagerTestInitHelper.initializeTestWorkManager(
            ApplicationProvider.getApplicationContext<Application>(),
            androidx.work.Configuration.Builder()
                .setExecutor(androidx.work.testing.SynchronousExecutor())
                .build(),
        )
    }

    @org.junit.After
    fun finish() = androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()

    private fun capture(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        compose.waitForIdle()
        File(dir).mkdirs()
        compose
            .onRoot()
            .captureToImage()
            .asAndroidBitmap()
            .compress(
                android.graphics.Bitmap.CompressFormat.PNG,
                100,
                File(dir, "$name.png").outputStream(),
            )
    }

    @Test
    fun `finished work stays under unread until read and then moves to recent`() {
        val reads = Collections.synchronizedList(mutableListOf<String>())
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
                            path == "/api/installations/fixture/api/reads" -> {
                                reads += request.body.readUtf8()
                                json("{\"read\":1,\"readAt\":1}")
                            }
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
                                        request.requestUrl?.encodedPath?.endsWith("/api/tasks") ==
                                            true
                                    )
                                        """{"tasks":[]}"""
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
                compose
                    .onNodeWithText("Le changelog est prêt", substring = true)
                    .assertDoesNotExist()
                compose.onNodeWithText("Trois nouveautés", substring = true).assertDoesNotExist()
                compose.onNodeWithTag("fil-section-unread").assertTextContains("2")
                capture("fil-unread-dark")
                theme = "light"
                capture("fil-unread-light")
                theme = "dark"
                compose
                    .onNodeWithContentDescription("Autres actions pour Rédiger le changelog 0.53")
                    .assertExists()
                compose
                    .onNodeWithContentDescription("Marquer comme lu : Rédiger le changelog 0.53")
                    .performClick()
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
                compose
                    .onNodeWithContentDescription("Marquer comme lu : Rédiger le changelog 0.53")
                    .assertDoesNotExist()
                compose
                    .onNodeWithContentDescription("Autres actions pour Rédiger le changelog 0.53")
                    .assertExists()
                compose.onNodeWithText("Répondre").assertExists()
                compose.onNodeWithText("Tout marquer lu").performClick()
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
                // The global header bulk-read action stays available for unread items in Besoin de
                // vous.
                compose.onNodeWithContentDescription("Tout marquer comme lu").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    reads.size == 3
                }
                assertEquals(
                    "{\"items\":[{\"finishedAt\":${chats[1].updatedAt},\"target\":{\"kind\":\"chat\",\"chatId\":\"${chats[1].id}\"}}]}",
                    reads[2],
                )
                compose.onNodeWithContentDescription("Tout marquer comme lu").assertDoesNotExist()
                capture("fil-read-dark")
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
                                        request.requestUrl?.encodedPath?.endsWith("/api/tasks") ==
                                            true
                                    )
                                        """{"tasks":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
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
                            val run =
                                Run(
                                    id = "done-run",
                                    taskId = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                                    status = "succeeded",
                                    trigger = "chat",
                                    finishedAt = chats.first().finishedAt,
                                )
                            return stream(LiveState(chat = chats.first().copy(run = run)))
                        }
                        if (path.endsWith("/chats/stream")) return stream(LiveState(chats = chats))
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
                                        request.requestUrl?.encodedPath?.endsWith("/api/tasks") ==
                                            true
                                    )
                                        """{"tasks":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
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
                            openRun = {},
                        )
                }
            }
            try {
                compose.waitUntil(20000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    started.get()
                }
                // Let the list arrive while the selected conversation response is still held.
                compose.waitUntil(10000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    compose
                        .onAllNodesWithTag("chat-page:765886cd-efa2-5d30-bdce-99340ee87a3d")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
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
    fun `pager follows local read marks immediately before the stream echoes them`() {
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
                                stream(LiveState(chats = streamChats))
                            path.startsWith("/api/installations/fixture/api/chats/") &&
                                path.endsWith("/stream") ->
                                stream(
                                    LiveState(
                                        chat =
                                            streamChats.first {
                                                path.endsWith("/chats/${it.id}/stream")
                                            }
                                    )
                                )
                            path == "/api/installations/fixture/api/reads" ->
                                json("{\"read\":1,\"readAt\":1}")
                            path == "/api/installations/fixture/api/overview" ||
                                path.endsWith("/models") ||
                                path == "/api/installations/fixture/api/accounts" -> json("{}")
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
                                        path.endsWith("/api/tasks") -> """{"tasks":[]}"""
                                        path.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                        else -> "[]"
                                    }
                                )
                        }
                    }
                }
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
            try {
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithTag("fil-section-unread")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                // Mark the unread result read locally; the mock stream never re-emits unread=false.
                compose
                    .onNodeWithContentDescription("Marquer comme lu : Résultat terminé")
                    .performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("fil-section-unread").fetchSemanticsNodes().isEmpty()
                }
                // Open the running conversation; the locally read result must sit AFTER it (in
                // Récent),
                // so swiping left reveals the read result rather than swiping right.
                compose.onNodeWithText("Travail en cours").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasTestTag("chat-page:${runningChat.id}") and isSelected())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithTag("conversation-pager").performTouchInput { swipeLeft() }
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
                        val json = { body: String ->
                            MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(body)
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
                            path == "/api/installations/fixture/api/agents" ->
                                json(
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(main))
                                    )
                                )
                            path == "/api/installations/fixture/api/chats/stream" ->
                                stream(LiveState(chats = listOf(blockedChat)))
                            path ==
                                "/api/installations/fixture/api/chats/${blockedChat.id}/stream" ->
                                stream(LiveState(chat = blockedChat))
                            path == "/api/installations/fixture/api/overview" ||
                                path.endsWith("/models") ||
                                path == "/api/installations/fixture/api/accounts" -> json("{}")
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
                                        path.endsWith("/api/tasks") -> """{"tasks":[]}"""
                                        path.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                        else -> "[]"
                                    }
                                )
                        }
                    }
                }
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
