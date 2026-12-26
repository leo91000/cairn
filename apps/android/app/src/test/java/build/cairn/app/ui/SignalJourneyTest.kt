package build.cairn.app.ui

import android.app.Application
import androidx.activity.compose.LocalOnBackPressedDispatcherOwner
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.analytics.Analytics
import build.cairn.app.analytics.PostHogOptions
import build.cairn.app.data.*
import build.cairn.app.system.SharedContent
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.SynchronousQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** The conversation the server creates. */
private const val CREATED = "7da5b743-0a48-5bb1-ae65-2edd832fe2ce"

/** Journeys through the redesigned home, search, new conversation, rules and settings. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SignalJourneyTest {
    @Test
    fun identityPaletteStartsWithBalisePrussianBlue() {
        assertEquals(Color(0xFF14365A), identityColor("h"))
    }

    @get:Rule val compose = createComposeRule()
    private var pressBack: () -> Unit = {}
    /** Starts a swipe from the edge, which shows the page below; [pressBack] completes it. */
    private var backGesture: () -> Unit = {}
    /** Android ended the app in the background, then the reader came back to it. */
    private var endProcess: () -> CairnViewModel = { error("No journey") }
    private var inputMode: InputModeManager? = null
    /** The target of a notification just opened. */
    private var notification by mutableStateOf("")
    /** What another app just shared. */
    private var shared by mutableStateOf<SharedContent?>(null)

    private val calls = CopyOnWriteArrayList<Triple<String, String, String>>()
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
    private val designer =
        Agent(
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            revision = "",
            createdAt = 0,
            id = "23fd6447-79ef-5b16-9e92-4e5efcc9a72d",
            name = "Designer",
            provider = "claude",
            access =
                AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    skills = null,
                    mcps = null,
                    projects = listOf("e11e98cf-45bf-5364-83b7-7606435a2154"),
                ),
        )
    private val manager = Project("bac8fd52-058a-52cd-8904-a2d40746b051", "Cairn")
    private val site = Project("e11e98cf-45bf-5364-83b7-7606435a2154", "Site vitrine")
    private val chats =
        listOf(
            Chat(
                id = "765886cd-efa2-5d30-bdce-99340ee87a3d",
                title = "Choisir la pagination",
                agentId = "23fd6447-79ef-5b16-9e92-4e5efcc9a72d",
                agentName = "Designer",
                pendingQuestions = 1,
                updatedAt = now - 60_000,
            ),
            Chat(
                id = "451f26a2-b83b-5559-b07e-9a031e6de7cb",
                title = "Refonte de l’application",
                agentName = "Agent principal",
                projectName = "Cairn",
                status = "running",
                execution =
                    ConversationExecution(
                        chatId = "451f26a2-b83b-5559-b07e-9a031e6de7cb",
                        status = "running",
                        startedAt = now - 14 * 60_000,
                    ),
                updatedAt = now - 120_000,
            ),
            Chat(
                id = "a2b21257-b699-5665-82a6-6ee68c85fe62",
                title = "Relecture de la PR",
                agentName = "Agent principal",
                updatedAt = now - 90_000_000,
            ),
        )

    @Volatile private var listedAgents = listOf(main, designer)
    /** Null while the server cannot list them. */
    @Volatile private var listedProjects: List<Project>? = listOf(manager, site)

    /** The rules that start an agent, and whether the one toggled runs. */
    @Volatile private var ruleRuns = true

    private fun listedRules(): String {
        val blocks = if (ruleRuns) "" else """{"kind":"disabled","reason":""}"""
        return """{"id":"night","name":"Sauvegarde de nuit","description":"","trigger":{"type":"clock","cron":"0 2 * * *","timezone":"UTC"},"blocks":[$blocks],"allowed":{"enable":true,"disable":true,"edit":true}}"""
    }

    /** Rules beside [listedRules]: one per section of the page. */
    @Volatile private var otherRules = ""
    /** The agents a rule may start. */
    @Volatile private var schedulable = listOf(main, designer)

    private fun scheduled(id: String, name: String, inDays: Long, agent: Agent, cron: String) =
        """{"id":"$id","name":"$name","description":"","startedAgentIds":["${agent.id}"],"creatorAccountId":"${if (agent == main) "someone" else "fixture-account"}","version":3,"trigger":{"type":"clock","cron":"$cron","timezone":"UTC"},"blocks":[],"nextRun":${
            java.time.ZonedDateTime.now().plusDays(inDays).withHour(9).withMinute(0).toInstant().toEpochMilli()
        },"allowed":{"disable":true,"edit":true,"runNow":true,"duplicate":true,"delete":true}}"""

    private fun ruleSections() =
        listOf(
                scheduled("deps", "Veille des dépendances", 1, designer, "0 9 * * 1"),
                scheduled("reviews", "Réponses aux avis", 3, main, "0 9 * * 2,5"),
                """{"id":"mails","name":"Résumé des mails","description":"","executionAgentId":"${main.id}","trigger":{"type":"clock","cron":"0 8 * * *","timezone":"UTC"},"blocks":[{"kind":"budgetExhausted"}],"allowed":{}}""",
                """{"id":"pr","name":"Relire chaque nouvelle PR","description":"","startedAgentIds":["${designer.id}"],"trigger":{"type":"cairn","hook":"replyReady"},"blocks":[],"allowed":{"disable":true}}""",
                """{"id":"clean","name":"Nettoyage des branches","description":"","executionAgentId":"${main.id}","trigger":{"type":"clock","cron":"0 8 1 * *","timezone":"UTC"},"blocks":[{"kind":"disabled"}],"allowed":{"enable":true}}""",
            )
            .joinToString("") { ",$it" }

    private fun openRule() =
        """{"id":"deps","creatorAccountId":"fixture-account","revision":"r","version":3,"nextRun":1796000000000,"blocks":[],"warnings":[],"repeatedOverlap":{"conversationId":"${chats.first().id}"},"allowed":{"disable":true,"edit":true,"runNow":true,"duplicate":true,"delete":true,"emergencyPause":true,"viewDetails":true},
           "definition":{"name":"Veille des dépendances","description":"Ouvre une PR par mise à jour majeure.","executionAgentId":"${designer.id}","trigger":{"type":"clock","cron":"0 9 * * 1","timezone":"UTC"},"steps":[{"type":"if","id":"free","condition":{"type":"not","condition":{"type":"ruleConversationWorking"}},"then":[{"type":"action","id":"start","action":{"type":"startAgent","agentId":"${designer.id}","prompt":{"type":"literal","value":"Mets les dépendances à jour."}}}],"otherwise":[]}]}}"""

    /** Whether the installation is recent enough to list the runs of a period. */
    private var knowsRuns = true

    private fun ruleRunsList(): String {
        val now = System.currentTimeMillis()
        val day = 86_400_000L
        val runs =
            listOf(
                    Triple(9 * day, "completed", false),
                    Triple(2 * day, "failed", false),
                    Triple(0L, "completed", false),
                    Triple(0L, "completed", true),
                )
                .joinToString(",") { (ago, status, skipped) ->
                    """{"id":"${java.util.UUID.randomUUID()}","ruleId":"${designer.id}","status":"$status","createdAt":${now - ago},"finishedAt":${now - ago + 660_000},"skipped":$skipped}"""
                }
        return """{"runs":[$runs],"latest":[],"upcoming":[],"runsTruncated":[],"upcomingTruncated":[]}"""
    }

    @org.junit.Before
    fun prepare() {
        val app = ApplicationProvider.getApplicationContext<Application>()

        androidx.work.testing.WorkManagerTestInitHelper.initializeTestWorkManager(
            app,
            androidx.work.Configuration.Builder()
                .setExecutor(androidx.work.testing.SynchronousExecutor())
                .build(),
        )
    }

    @org.junit.After
    fun finish() = androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()

    private fun stream(state: LiveState, events: List<ChatEvent> = emptyList()): MockResponse {
        val frame =
            "event: batch\nid: 1\ndata: ${wireJson.encodeToString(timelineBatch(events, state, true, false))}\n\n"
        return MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(frame + ": keepalive\n\n".repeat(100000))
            .throttleBody(frame.toByteArray().size.toLong(), 1, TimeUnit.SECONDS)
    }

    private fun json(body: String) =
        MockResponse().setHeader("Content-Type", "application/json").setBody(body)

    /**
     * Each journey opens two clients. Their idle threads would otherwise last a minute, and enough
     * journeys in a row reach the machine's thread limit: a request then never gets its answer.
     */
    private fun briefClient() =
        OkHttpClient.Builder()
            .dispatcher(
                okhttp3.Dispatcher(
                    ThreadPoolExecutor(0, Int.MAX_VALUE, 1, TimeUnit.SECONDS, SynchronousQueue())
                )
            )
            .build()

    private fun journey(
        claudeConnected: Boolean = true,
        liveEvents: List<ChatEvent> = emptyList(),
        feedChats: List<Chat> = chats,
        usableAgents: List<String>? = null,
        /** Holds the answer to a sent message until it opens. */
        accept: java.util.concurrent.CountDownLatch? = null,
        /** Holds the creation of a conversation until it opens. */
        create: java.util.concurrent.CountDownLatch? = null,
        /** How many messages the server refuses first. */
        refused: java.util.concurrent.atomic.AtomicInteger =
            java.util.concurrent.atomic.AtomicInteger(),
        refusal: Int = 400,
        /** The new conversation as the server reads it back. */
        reread: () -> Chat? = { null },
        restoration: StateRestorationTester? = null,
        body: (CairnViewModel) -> Unit,
    ) {
        // Only a member has a limited list of agents.
        fun asReader(fixture: String) =
            if (usableAgents == null) fixture else fixture.replace("\"owner\"", "\"member\"")
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        calls += Triple(request.method!!, request.path!!, request.body.readUtf8())
                        return when {
                            path == "/api/installations" ->
                                json(asReader(beaconInstallationsFixture()))
                            path == "/api/account/session" ->
                                json(asReader(beaconAccountFixture("fixture")))
                            path == "/api/installations/fixture/api/agents" ->
                                json(
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listedAgents)
                                    )
                                )
                            path == "/api/installations/fixture/api/projects" ->
                                listedProjects?.let {
                                    json(
                                        wireJson.encodeToString(
                                            build.cairn.contracts.ListProjectsOutput(it)
                                        )
                                    )
                                } ?: json("""{"error":"Indisponible"}""").setResponseCode(500)
                            usableAgents != null && path.endsWith("/api/usable-agents") ->
                                json(
                                    wireJson.encodeToString(
                                        build.cairn.contracts.UsableAgentsOutput(usableAgents)
                                    )
                                )
                            path == "/api/installations/fixture/api/schedule/preview" ->
                                json("{\"occurrences\":[${now + 3_600_000},${now + 90_000_000}]}")
                            request.method == "DELETE" &&
                                path == "/api/installations/fixture/api/projects/${manager.id}" -> {
                                listedProjects = listOf(site)
                                json("""{"deleted":true}""")
                            }
                            path == "/api/installations/fixture/api/skills" ->
                                json(
                                    wireJson.encodeToString(
                                        listOf(
                                            Skill(name = "revue", description = "Guide de revue")
                                        )
                                    )
                                )
                            path == "/api/installations/fixture/api/mcps" -> json("""{"mcps":[]}""")
                            path == "/api/installations/fixture/api/chats/stream" ->
                                stream(LiveState(chats = feedChats))
                            path == "/api/installations/fixture/api/chats" &&
                                request.method == "POST" -> {
                                create?.await(30, TimeUnit.SECONDS)
                                json(
                                    wireJson.encodeToString(
                                        Chat(
                                            id = "7da5b743-0a48-5bb1-ae65-2edd832fe2ce",
                                            agentId = "23fd6447-79ef-5b16-9e92-4e5efcc9a72d",
                                        )
                                    )
                                )
                            }
                            path.startsWith("/api/installations/fixture/api/chats/") &&
                                path.endsWith("/stream") -> {
                                val id =
                                    path
                                        .removePrefix("/api/installations/fixture/api/chats/")
                                        .removeSuffix("/stream")
                                stream(
                                    LiveState(
                                        chat =
                                            feedChats.find { it.id == id }
                                                ?: Chat(
                                                    id = id,
                                                    agentId =
                                                        "23fd6447-79ef-5b16-9e92-4e5efcc9a72d",
                                                )
                                    ),
                                    if (id == "451f26a2-b83b-5559-b07e-9a031e6de7cb") liveEvents
                                    else emptyList(),
                                )
                            }
                            path.startsWith("/api/installations/fixture/api/chats/") &&
                                path.endsWith("/messages") -> {
                                accept?.await(30, TimeUnit.SECONDS)
                                if (refused.getAndDecrement() > 0)
                                    json("""{"error":"Refusé"}""").setResponseCode(refusal)
                                else
                                    json(
                                        wireJson.encodeToString(
                                            ChatMessage(id = "00000000-0000-4000-8000-000000000089")
                                        )
                                    )
                            }
                            path == "/api/installations/fixture/api/chats/$CREATED" ->
                                json(reread()?.let { wireJson.encodeToString(it) } ?: "{}")
                            path == "/api/installations/fixture/api/accounts" ->
                                json(
                                    "{\"accounts\":[{\"id\":\"a\",\"provider\":\"codex\",\"name\":\"Pro\",\"state\":\"ready\",\"remainingPercent\":64.0,\"stale\":false}" +
                                        (if (claudeConnected)
                                            ",{\"id\":\"c\",\"provider\":\"claude\",\"name\":\"Claude\",\"state\":\"ready\"}"
                                        else "") +
                                        "],\"required\":[" +
                                        (if (claudeConnected) "" else "\"claude\"") +
                                        "]}"
                                )
                            path == "/api/installations/fixture/api/onepassword" -> json("[]")
                            path == "/api/installations/fixture/api/hook-rules" ->
                                json("""{"rules":[${listedRules()}$otherRules]}""")
                            path == "/api/installations/fixture/api/hook-rules/catalog" &&
                                otherRules.isNotEmpty() ->
                                json(
                                    wireJson.encodeToString(
                                        rootSchemaCatalog()
                                            .copy(
                                                agents =
                                                    schedulable.map {
                                                        build.cairn.contracts.RuleCatalogAgent(
                                                            it.id,
                                                            it.name,
                                                            false,
                                                        )
                                                    }
                                            )
                                    )
                                )
                            path == "/api/installations/fixture/api/hook-rules/clean/enabled" ->
                                json("""{"error":"Limite de règles atteinte."}""")
                                    .setResponseCode(409)
                            path == "/api/installations/fixture/api/hook-rules/reviews" ->
                                json("""{"error":"Règle introuvable."}""").setResponseCode(404)
                            path == "/api/installations/fixture/api/hook-rules/runs" ->
                                if (knowsRuns) json(ruleRunsList())
                                else
                                    json("""{"error":"UUID parsing failed"}""").setResponseCode(400)
                            path == "/api/installations/fixture/api/hook-rules/validate" -> {
                                val body = wireJson.parseToJsonElement(calls.last().third)
                                val proposed = body.obj("definition")
                                val code = (proposed ?: body).text("code")
                                val definition =
                                    proposed
                                        ?: wireJson
                                            .parseToJsonElement(openRule())
                                            .obj("definition")!!
                                json(
                                    ruleObject(
                                            "definition" to
                                                definition.patch("code" to JsonPrimitive(code))
                                        )
                                        .toString()
                                )
                            }
                            path == "/api/installations/fixture/api/hook-rules/deps" -> {
                                val rule = wireJson.parseToJsonElement(openRule()).jsonObject
                                val saved =
                                    calls
                                        .last()
                                        .third
                                        .takeIf { request.method == "PUT" }
                                        ?.let {
                                            wireJson.parseToJsonElement(it).obj("definition")
                                        }
                                json(
                                    rule
                                        .patch("definition" to (saved ?: rule["definition"]))
                                        .toString()
                                )
                            }
                            path == "/api/installations/fixture/api/hook-rules/deps/triggerings" ->
                                json(
                                    """{"triggerings":[{"id":"t2","status":"running","actions":0,"version":3,"createdAt":1795900000000},{"id":"t1","status":"completed","actions":1,"version":3,"createdAt":1795000000000,"finishedAt":1795000660000}],"withoutEffect":0}"""
                                )
                            path == "/api/installations/fixture/api/hook-rules/schedule/preview" ->
                                json("""{"timezone":"UTC","occurrences":[1796000000000]}""")
                            path == "/api/installations/fixture/api/hook-rules/night/enabled" -> {
                                ruleRuns = calls.last().third.contains("true")
                                json(listedRules())
                            }
                            path == "/api/installations/fixture/api/plugins" ->
                                json(
                                    wireJson.encodeToString(
                                        PluginCatalog(
                                            packages =
                                                listOf(
                                                    PluginEntry(
                                                        id = "onepassword",
                                                        builtin = true,
                                                        manifest =
                                                            PluginManifest(
                                                                name = "1Password",
                                                                id = "fixture",
                                                                version = "1.0.0",
                                                                apiVersion = 2,
                                                                capabilities = emptyList(),
                                                            ),
                                                        status = "active",
                                                        active = null,
                                                        setup = null,
                                                        versions = emptyList(),
                                                    )
                                                ),
                                            capabilities = emptyList(),
                                            connections = emptyList(),
                                        )
                                    )
                                )
                            else -> json("{}")
                        }
                    }
                }
            val vault = MemoryVault()
            fun workspace() =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                ) { origin, installationId ->
                    CairnApi(origin, vault, briefClient(), installationId)
                }
            // Not observed: only a composition started after the process ended sees the next one.
            var vm = workspace()
            endProcess = {
                vm.api.closeStreams()
                vm = workspace()
                checkNotNull(restoration).emulateSavedInstanceStateRestore()
                vm
            }
            val content: @Composable () -> Unit = {
                LaunchedEffect(vm) {
                    vm.state.first { it.ready }
                    try {
                        if (vm.state.value.installation == null)
                            vm.connect(server.url("/").toString())
                    } catch (e: ApiException) {
                        // The workspace stays open without the lists the server refused.
                        if (listedProjects != null) throw e
                    }
                }
                val back =
                    checkNotNull(LocalOnBackPressedDispatcherOwner.current).onBackPressedDispatcher
                pressBack = back::onBackPressed
                backGesture = {
                    fun at(progress: Float) =
                        androidx.activity.BackEventCompat(
                            0f,
                            0f,
                            progress,
                            androidx.activity.BackEventCompat.EDGE_LEFT,
                        )
                    back.dispatchOnBackStarted(at(0f))
                    back.dispatchOnBackProgressed(at(0.5f))
                }
                CompositionLocalProvider(
                    LocalInputModeManager provides (inputMode ?: LocalInputModeManager.current)
                ) {
                    CairnTheme("light") {
                        CairnApp(
                            vm = vm,
                            targetChat = notification,
                            targetCacheScope =
                                if (notification.isEmpty()) ""
                                else server.url("/").toString() + "fixture",
                            consumedTarget = { notification = "" },
                            shared = shared,
                            consumedShared = { shared = null },
                        )
                    }
                }
            }
            if (restoration != null) restoration.setContent(content)
            else compose.setContent(content)
            try {
                compose.waitUntil(30000) {
                    vm.state.value.installation != null && !vm.state.value.busy
                }
                assertEquals(usableAgents, vm.state.value.usableAgents)
                body(vm)
            } finally {
                runCatching { vm.api }.getOrNull()?.closeStreams()
            }
        }
    }

    private fun waitText(value: String, substring: Boolean = false) =
        compose.waitUntil(15000) {
            compose
                .onAllNodesWithText(value, substring = substring)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

    private fun waitTag(tag: String) =
        compose.waitUntil(15000) {
            compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
        }

    private fun waitDescription(value: String, substring: Boolean = false) =
        compose.waitUntil(15000) {
            compose
                .onAllNodesWithContentDescription(value, substring = substring)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

    private fun waitCall(method: String, path: String) =
        compose.waitUntil(15000) {
            // Reading the tree lets Robolectric run the main looper, where request coroutines
            // resume.
            // Sheets add a second root, so read them all.
            compose.onAllNodes(isRoot()).fetchSemanticsNodes()
            calls.any { it.first == method && it.second.startsWith(path) }
        }

    private fun capture(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        compose.waitForIdle()
        File(dir).mkdirs()
        // A drawer or a sheet is a window above the page.
        val dialog = compose.onAllNodes(isDialog())
        (if (dialog.fetchSemanticsNodes().isEmpty()) compose.onRoot() else dialog.onLast())
            .captureToImage()
            .asAndroidBitmap()
            .compress(
                android.graphics.Bitmap.CompressFormat.PNG,
                100,
                File(dir, "$name.png").outputStream(),
            )
    }

    @Test
    fun `finished rows retain their completion status for accessibility`() =
        journey(feedChats = listOf(chats.last().copy(status = "succeeded"))) {
            waitText("Récentes")
            compose.onNodeWithTag("fil-section-recent").performClick()
            waitText("Relecture de la PR")
            compose
                .onNodeWithText("Relecture de la PR")
                .assert(
                    SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Terminée")
                )
        }

    @Test
    fun `quota waits appear under scheduled resumptions without a countdown`() =
        journey(
            feedChats =
                listOf(
                    Chat(
                        id = "ace4e77b-1dbf-57a6-9875-4dc3aa7f563b",
                        title = "Attendre le quota",
                        status = "running",
                        accountWaitReason =
                            "Usage exhausted. Waiting for an available Codex account to resume.",
                    )
                )
        ) {
            waitText("Attendre le quota")
            compose.onNodeWithTag("fil-section-waiting").assertTextContains("Prévues")
            compose.onNodeWithText("En attente de quota · Agent").assertExists()
            compose.onNodeWithTag("fil-section-live").assertDoesNotExist()
            compose
                .onAllNodesWithTag("chat-working-avatar", useUnmergedTree = true)
                .assertCountEquals(0)
        }

    @Test
    fun `compact fil leaves finding conversations by project to the header search`() =
        journey(
            feedChats =
                listOf(
                    chats.first().copy(projectName = "Atlas"),
                    chats.last().copy(status = "succeeded", projectName = "Atlas"),
                    chats[1],
                )
        ) {
            waitText("Choisir la pagination")
            compose.onNodeWithText("Relecture de la PR").assertDoesNotExist()
            // Search can also find a conversation hidden by a collapsed section.
            compose.onNodeWithContentDescription("Filtrer le fil").assertDoesNotExist()
            compose.onNode(hasSetTextAction()).assertDoesNotExist()
            compose.onNodeWithContentDescription("Rechercher").performClick()
            compose.onNodeWithTag("search-field").performTextInput("  aTlAs  ")
            waitText("CONVERSATIONS")
            compose.onNodeWithText("Choisir la pagination").assertExists()
            compose.onNodeWithText("Relecture de la PR").assertExists()
            compose.onNodeWithText("Refonte de l’application").assertDoesNotExist()
        }

    @Test
    fun `compact fil keeps the scheduled resume time`() =
        journey(
            feedChats =
                listOf(
                    Chat(
                        id = "ace4e77b-1dbf-57a6-9875-4dc3aa7f563b",
                        title = "Reprise CI",
                        status = "succeeded",
                        wakeup =
                            build.cairn.contracts.ChatWakeup(
                                id = "wait",
                                messageId = null,
                                reason = "CI",
                                seconds = 420,
                                createdAt = now,
                                wakeAt = now + 420_000,
                            ),
                    )
                )
        ) {
            waitText("Reprise CI")
            compose
                .onNodeWithTag("fil-wait-time", useUnmergedTree = true)
                .assertTextContains("min", substring = true)
        }

    @Test
    fun `fil groups what needs the user, live work and recent conversations`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithTag("fil-section-needs_you").assertTextContains("À traiter")
        compose.onNodeWithText("Répondre").assertExists()
        compose.onNodeWithTag("fil-section-live").assertTextContains("En cours")
        compose
            .onNodeWithTag("fil-section-recent")
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Repliée"))
        compose.onNodeWithText("Relecture de la PR").assertDoesNotExist()
        capture("fil-light")
        // A running conversation shows the live working indicator.
        waitText("Refonte de l’application")
        compose.onNodeWithText("Refonte de l’application").performClick()
        compose.waitUntil(15000) {
            compose.onAllNodesWithTag("agent-working").fetchSemanticsNodes().isNotEmpty()
        }
        compose
            .onNodeWithTag("agent-working")
            .assert(hasContentDescription("Agent principal réfléchit"))
        compose
            .onNodeWithContentDescription("Panneau de la conversation")
            .assert(hasStateDescription("Agent principal travaille"))
        compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
        capture("conversation-panel-light")
        compose.closeDrawer("conversation-tools-drawer")
        compose.onNodeWithContentDescription("Conversations").performClick()
        capture("conversation-drawer-light")
        compose.openDrawerTab("Fil")
        // Answering a question opens its conversation.
        waitText("Répondre")
        compose.onNodeWithText("Répondre").performClick()
        waitDescription("Titre de la conversation : Choisir la pagination")
    }

    private fun waitPage(tag: String) =
        compose.waitUntil(15000) {
            compose.onAllNodes(hasTestTag(tag) and isSelected()).fetchSemanticsNodes().isNotEmpty()
        }

    @Test
    fun `a conversation waiting for a background task says so instead of working`() =
        journey(
            liveEvents =
                listOf(
                    ChatEvent(
                        id = 1,
                        createdAt = now - 20 * 60_000,
                        type = "chat.user",
                        text = "Surveille la CI de la PR 77",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf("text" to JsonPrimitive("Surveille la CI de la PR 77"))
                            ),
                    ),
                    ChatEvent(
                        id = 2,
                        createdAt = now - 13 * 60_000,
                        type = "turn.waiting",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "type" to JsonPrimitive("turn.waiting"),
                                    "tasks" to
                                        buildJsonArray {
                                            addJsonObject {
                                                put("id", "ci")
                                                put(
                                                    "description",
                                                    "Wait for PR 77 update and completed CI",
                                                )
                                            }
                                        },
                                )
                            ),
                    ),
                )
        ) {
            waitText("Refonte de l’application")
            compose.onNodeWithText("Refonte de l’application").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-waiting").fetchSemanticsNodes().isNotEmpty()
            }
            compose
                .onNodeWithTag("agent-waiting")
                .assert(
                    hasContentDescription(
                        "En attente d’une tâche en arrière-plan : Wait for PR 77 update and completed CI. L’agent reprend quand elle se termine."
                    )
                )
            compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
            // The header names the wait instead of the agent working; the timeline times it.
            compose
                .onNode(
                    hasStateDescription("Tâche en arrière-plan") and
                        hasAnyAncestor(hasTestTag("conversation-header")),
                    useUnmergedTree = true,
                )
                .assertExists()
            capture("chat-background-wait-light")
        }

    @Test
    fun `fil shows one kind of conversation, then all of them again`() = journey {
        waitText("Choisir la pagination")
        compose
            .onNodeWithTag("fil-filters")
            .onChildren()
            .filterToOne(hasText("Récentes"))
            .performClick()
        // A chosen chip opens its section even though it is folded in the whole list.
        waitText("Relecture de la PR")
        compose.onNodeWithTag("fil-section-needs_you").assertDoesNotExist()
        compose.onNodeWithTag("fil-section-live").assertDoesNotExist()

        compose
            .onNodeWithTag("fil-filters")
            .onChildren()
            .filterToOne(hasText("Tout"))
            .performClick()
        waitTag("fil-section-needs_you")
        compose.onNodeWithText("Relecture de la PR").assertDoesNotExist()
    }

    @Test
    fun `a project narrows the fil and becomes the new conversation's project`() =
        journey(
            feedChats =
                chats.mapIndexed { index, chat ->
                    chat.copy(
                        projectId = "e11e98cf-45bf-5364-83b7-7606435a2154".takeIf { index == 0 }
                    )
                }
        ) {
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Refonte de l’application")
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            compose.onNodeWithText("Choisir la pagination").assertExists()
            compose.onNodeWithContentDescription("Fil · Site vitrine").assertExists()

            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose
                .onNode(
                    hasContentDescription("Projet : Site vitrine") and
                        hasAnyAncestor(hasTestTag("composer-target"))
                )
                .assertExists()
        }

    @Test
    fun `a project the default agent may not use proposes one that may`() {
        listedAgents =
            listOf(
                main.copy(access = checkNotNull(main.access).copy(projects = listOf(manager.id))),
                designer,
            )
        journey(feedChats = chats.map { it.copy(projectId = site.id) }) {
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose.onNodeWithContentDescription("Agent : Designer").assertExists()
            compose
                .onNode(
                    hasContentDescription("Projet : Site vitrine") and
                        hasAnyAncestor(hasTestTag("composer-target"))
                )
                .assertExists()
        }
    }

    @Test
    fun `a conversation opened before the agents load keeps the shown project`() {
        listedAgents = emptyList()
        journey(feedChats = chats.map { it.copy(projectId = site.id) }) { vm ->
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")

            listedAgents =
                listOf(
                    main.copy(
                        access = checkNotNull(main.access).copy(projects = listOf(manager.id))
                    ),
                    designer,
                )
            compose.runOnIdle { vm.perform { refresh() } }
            waitDescription("Agent : Designer")
            compose
                .onNode(
                    hasContentDescription("Projet : Site vitrine") and
                        hasAnyAncestor(hasTestTag("composer-target"))
                )
                .assertExists()
        }
    }

    @Test
    fun `an agent chosen before the projects load is never replaced`() {
        val restoration = StateRestorationTester(compose)
        listedAgents =
            listOf(
                main.copy(access = checkNotNull(main.access).copy(projects = listOf(manager.id))),
                designer,
            )
        journey(
            feedChats = chats.map { it.copy(projectId = site.id) },
            restoration = restoration,
        ) {
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            listedProjects = null
            val vm = endProcess()
            waitDescription("Fil · Tous les projets")

            compose.onNodeWithContentDescription("Agents").performClick()
            waitDescription("Discuter avec Agent principal")
            compose.onNodeWithContentDescription("Discuter avec Agent principal").performClick()
            waitDescription("Agent : Agent principal")
            waitDescription("Projet : Projet")

            listedProjects = listOf(manager, site)
            compose.runOnIdle { vm.perform { refresh() } }
            waitDescription("Projet : Tous les projets")
            compose.onNodeWithContentDescription("Agent : Agent principal").assertExists()
        }
    }

    @Test
    fun `a message written before the projects load still goes to the shown project`() {
        val restoration = StateRestorationTester(compose)
        listedAgents =
            listOf(
                main.copy(access = checkNotNull(main.access).copy(projects = listOf(manager.id))),
                designer,
            )
        journey(
            feedChats = chats.map { it.copy(projectId = site.id) },
            restoration = restoration,
        ) {
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            listedProjects = null
            val vm = endProcess()
            waitDescription("Fil · Tous les projets")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitDescription("Agent : Agent")

            // A list never read is not an empty one.
            compose.onNodeWithContentDescription("Projet : Projet").performClick()
            waitTag("new-conversation-target")
            waitText("Projets indisponibles. Nouvel essai dans quelques instants.")
            compose.onNodeWithContentDescription("Projet : Projet").performClick()

            compose.onNode(hasSetTextAction()).performTextInput("Refaire la page d’accueil")
            compose.onNodeWithContentDescription("Fermer").performClick()
            waitTag("fil")

            listedProjects = listOf(manager, site)
            compose.runOnIdle { vm.perform { refresh() } }
            waitDescription("Fil · Site vitrine")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("new-conversation-draft")
            compose.onNodeWithTag("new-conversation-draft").performClick()
            waitField("Refaire la page d’accueil")
            waitDescription("Agent : Designer")
            compose
                .onNode(
                    hasContentDescription("Projet : Site vitrine") and
                        hasAnyAncestor(hasTestTag("composer-target"))
                )
                .assertExists()
        }
    }

    @Test
    fun `deleting the shown project shows and proposes every project again`() {
        listedProjects = listOf(site)
        journey(feedChats = chats.map { it.copy(projectId = site.id) }) { vm ->
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            listedProjects = emptyList()
            compose.runOnIdle { vm.perform { refresh() } }
            waitDescription("Fil · Tous les projets")

            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitDescription("Projet : Tous les projets")
            compose.onNode(hasSetTextAction()).performTextInput("Bonjour")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats")
            val sent = calls.first { it.first == "POST" && it.second.endsWith("/api/chats") }.third
            assertNull(
                wireJson
                    .parseToJsonElement(sent)
                    .jsonObject["projectId"]
                    ?.jsonPrimitive
                    ?.contentOrNull
            )
        }
    }

    @Test
    fun `a first message keeps its project while the projects are not loaded`() {
        listedProjects = null
        journey { vm ->
            waitText("Choisir la pagination")
            compose.runOnIdle {
                vm.chatDrafts[newDraftKey()] = siteDraft("Reprendre la page d’accueil")
            }
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("new-conversation-draft")
            compose.onNodeWithTag("new-conversation-draft").performClick()
            waitField("Reprendre la page d’accueil")
            compose.onNodeWithContentDescription("Projet : Tous les projets").assertDoesNotExist()
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats")
            val sent = calls.first { it.first == "POST" && it.second.endsWith("/api/chats") }.third
            assertEquals(
                site.id,
                wireJson.parseToJsonElement(sent).jsonObject["projectId"]?.jsonPrimitive?.content,
            )
            // Nor is its agent read: the server picks that agent's own coding agent.
            fun messages() = calls.filter { it.first == "POST" && it.second.endsWith("/messages") }
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                messages().isNotEmpty()
            }
            assertEquals(
                "",
                wireJson
                    .parseToJsonElement(messages().first().third)
                    .jsonObject["provider"]
                    ?.jsonPrimitive
                    ?.content
                    .orEmpty(),
            )
        }
    }

    @Test
    fun `an unsent first message can be picked up from another new conversation`() = journey { vm ->
        waitText("Choisir la pagination")
        compose.runOnIdle {
            vm.chatDrafts[newDraftKey()] = siteDraft("Reprendre la page d’accueil")
        }
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("new-conversation-draft")
        compose.onNode(hasSetTextAction()).performTextInput("Autre idée")
        compose.onNodeWithTag("new-conversation-draft").performClick()
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasSetTextAction() and hasText("Reprendre la page d’accueil"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithContentDescription("Agent : Designer").assertExists()
        // The message left behind is kept the same way.
        compose.onNodeWithTag("new-conversation-draft").assertTextContains("Autre idée")
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitTag("fil")
    }

    @Test
    fun `the dock's field is written in at once`() = journey {
        waitText("Choisir la pagination")
        compose.waitForIdle()
        compose.mainClock.autoAdvance = false
        try {
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            // Well before the page behind has gone.
            repeat(6) { compose.mainClock.advanceTimeByFrame() }
            compose.onNode(hasSetTextAction()).assertIsFocused()
        } finally {
            compose.mainClock.autoAdvance = true
        }
        waitTag("composer-target")
        // The field gave way to the composer, which keeps the focus.
        compose.onNodeWithTag("dock").assertDoesNotExist()
        compose.onNode(hasSetTextAction()).assertIsFocused().performTextInput("Autre idée")
        compose.onNodeWithTag("conversation-send").assertIsEnabled()
    }

    @Test
    fun `the agent and the project are chosen apart`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("composer-target")
        fun inside(text: String) =
            compose.onNode(hasText(text) and hasAnyAncestor(hasTestTag("new-conversation-target")))
        fun chip(name: String) =
            compose.onNode(
                hasContentDescription(name) and hasAnyAncestor(hasTestTag("composer-target"))
            )

        chip("Projet : Tous les projets").performClick()
        waitTag("new-conversation-target")
        inside("Designer").assertDoesNotExist()
        inside("Site vitrine").performClick()
        waitDescription("Projet : Site vitrine")
        compose.waitForIdle()
        compose.onNodeWithTag("new-conversation-target").assertDoesNotExist()

        chip("Agent : Agent principal").performClick()
        waitTag("new-conversation-target")
        inside("Site vitrine").assertDoesNotExist()
        inside("Designer").performClick()
        waitDescription("Agent : Designer")
        compose.waitForIdle()
        compose.onNodeWithTag("new-conversation-target").assertDoesNotExist()
        chip("Projet : Site vitrine").assertExists()
        // Choosing leaves the keyboard where it was; a tap beside the choices closes it.
        compose.onNode(hasSetTextAction()).assertIsFocused()

        // One choice takes the place of the other.
        chip("Agent : Designer").performClick()
        waitTag("new-conversation-target")
        chip("Projet : Site vitrine").performClick()
        compose.waitForIdle()
        inside("Designer").assertDoesNotExist()
        inside("Tous les projets").assertExists()
        chip("Projet : Site vitrine").performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("new-conversation-target").assertDoesNotExist()
        compose.onNode(hasSetTextAction()).assertIsFocused()
        compose.onNodeWithTag("conversation-history").performTouchInput {
            click(Offset(centerX, height * .4f))
        }
        compose.onNode(hasSetTextAction()).assertIsNotFocused()
    }

    @Test
    fun `out of touch mode a choice gives the focus back to its chip`() {
        inputMode =
            object : InputModeManager {
                override val inputMode = InputMode.Keyboard

                override fun requestInputMode(inputMode: InputMode) = false
            }
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            fun chip(agent: String) = compose.onNodeWithContentDescription("Agent : $agent")
            fun row(agent: String) =
                compose.onNode(
                    hasText(agent) and
                        hasAnyAncestor(hasTestTag("new-conversation-target")) and
                        hasRequestFocusAction()
                )

            chip("Agent principal").performMouseInput { click() }
            waitTag("new-conversation-target")
            row("Designer").performMouseInput { click() }
            waitDescription("Agent : Designer")
            compose.waitForIdle()
            chip("Designer").assertIsFocused()

            chip("Designer").performClick()
            waitTag("new-conversation-target")
            row("Agent principal").performSemanticsAction(SemanticsActions.RequestFocus)
            row("Agent principal").assertIsFocused().performClick()
            waitDescription("Agent : Agent principal")
            compose.waitForIdle()
            chip("Agent principal").assertIsFocused()
        }
    }

    @Test
    fun `a new conversation closes onto the page it unfolded from`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Règles").performClick()
        waitSelected("Règles")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("composer-target")
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitSelected("Règles")
    }

    @Test
    fun `settings stay reachable after following their link to the agents`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Espace").performClick()
        waitTag("space")
        openAgentsFromSettings()
        waitSelected("Agents")
        // The tab comes back where it was left.
        compose.onNodeWithContentDescription("Espace").performClick()
        waitTag("settings-home")
        compose.onNodeWithContentDescription("Retour").performClick()
        waitTag("space")
        waitSelected("Espace")
        compose.onNodeWithContentDescription("Fil").performClick()
        waitText("Choisir la pagination")
    }

    @Test
    fun `the agents tab shows those at work first and follows the shown project`() {
        listedAgents =
            listOf(
                designer.copy(
                    id = "5f0c7d1e-0f0a-4c0e-8f61-0d2f3b1f7a11",
                    name = "Veille",
                    access = checkNotNull(designer.access).copy(projects = listOf(manager.id)),
                ),
                designer.copy(description = "Maquettes et textes"),
                main.copy(description = "Généraliste"),
            )
        // The main agent works on another project than the one shown later.
        val mine = chats.map {
            if (it.agentId.isEmpty()) it.copy(agentId = main.id, projectId = manager.id) else it
        }
        journey(feedChats = mine) {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Agents").performClick()
            waitText("Vous pose une question")
            compose.onNodeWithText("Au travail").assertExists()
            compose.onNodeWithText("Refonte de l’application").assertExists()
            compose.onNodeWithText("Disponibles").assertExists()
            capture("agents")
            assertEquals(3, compose.onAllNodesWithTag("agent-row").fetchSemanticsNodes().size)
            fun top(text: String) = compose.onNodeWithText(text).getUnclippedBoundsInRoot().top
            val order = listOf("Au travail", "Designer", "Agent principal", "Disponibles", "Veille")
            assertEquals(order, order.sortedBy { top(it).value })

            compose.onNodeWithTag("agents-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Agents · Site vitrine")
            // This one only works on another project.
            compose.onNodeWithText("Veille").assertDoesNotExist()
            compose.onNodeWithText("Designer").assertExists()
            compose.onNodeWithText("Agent principal").assertExists()
            compose.onNodeWithText("Refonte de l’application").assertExists()
            compose.onNodeWithText("Disponibles").assertDoesNotExist()
            compose.onNodeWithContentDescription("Fil").performClick()
            waitDescription("Fil · Site vitrine")
        }
    }

    @Test
    fun `an agent's page gathers its conversations and the rules that use it`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitTag("agent-row")
        compose.onNodeWithText("Designer").performClick()
        waitText("Sauvegarde de nuit")
        compose.onNodeWithText("Choisir la pagination").assertExists()
        // Another agent's work stays on its own page.
        compose.onNodeWithText("Refonte de l’application").assertDoesNotExist()
        capture("agent-activity")

        val rule = "Activer Sauvegarde de nuit"
        compose.onNodeWithContentDescription(rule).assertIsOn().performClick()
        waitCall("POST", "/api/installations/fixture/api/hook-rules/night/enabled")
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasContentDescription(rule) and isOff())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        waitText("Désactivée")
        compose.openAgentTab("Accès")
        capture("agent-access")
        compose.openAgentTab("Réglages")
        capture("agent-settings")
        compose.onNodeWithTag("agent-section-Identity").performScrollTo().performClick()
        waitText("Réglages de Designer")
        capture("agent-identity")

        // Leaving for a conversation would lose the change: the page asks first.
        compose
            .onNode(hasSetTextAction() and hasText("Designer"))
            .performTextReplacement("Atelier graphique")
        capture("agent-unsaved")
        compose.onNodeWithContentDescription("Retour").performClick()
        compose.openAgentTab("Activité")
        compose.onNodeWithText("Choisir la pagination").performScrollTo().performClick()
        waitText("Quitter sans enregistrer ?")
        compose.onNodeWithText("Continuer").performClick()
        compose.onNodeWithTag("agent-overview").assertExists()
        compose.onNodeWithText("Choisir la pagination").performClick()
        waitText("Quitter sans enregistrer ?")
        compose.onNodeWithText("Quitter").performClick()
        waitTag("chat-page:${chats.first().id}")
    }

    @Test
    fun `an agent's long history is laid out as it scrolls`() {
        val finished =
            List(80) {
                chats
                    .first()
                    .copy(
                        id = "finished-$it",
                        title = "Terminée $it",
                        agentId = designer.id,
                        status = "succeeded",
                        pendingQuestions = 0,
                        unread = false,
                        updatedAt = 1_700_000_000_000 - it,
                    )
            }
        journey(feedChats = finished) {
            compose.waitForIdle()
            waitDescription("Agents")
            compose.onNodeWithContentDescription("Agents").performClick()
            waitTag("agent-row")
            compose.onNodeWithText("Designer").performClick()
            // The section exists while the conversations load; its title comes with them.
            waitText("Maintenant")
            compose.onNodeWithTag("agent-overview").performScrollToKey("activity:recent")
            compose.onNodeWithText("Tout voir").performClick()
            compose.onNodeWithTag("agent-overview").performScrollToKey("activity:rules")
            waitText("Sauvegarde de nuit")
            compose.onNodeWithTag("agent-overview").performScrollToNode(hasText("Terminée 40"))
            val laidOut =
                compose.onAllNodes(hasText("Terminée", substring = true)).fetchSemanticsNodes().size
            assertTrue("$laidOut rows", laidOut in 1..30)

            // The rules were read once: coming back to them does not lay them out again.
            fun reads() = calls.count { it.second.contains("/hook-rules/catalog") }
            assertEquals(1, reads())
            compose.onNodeWithTag("agent-overview").performScrollToKey("activity:rules")
            compose.onNodeWithText("Sauvegarde de nuit").assertExists()
            assertEquals(1, reads())
            assertTrue(calls.any { it.second.endsWith("/hook-rules?agentId=${designer.id}") })
            compose.onNodeWithTag("agent-overview").performScrollToNode(hasText("Terminée 40"))

            // The rows now pass under the header: a press between its controls stays there.
            compose.onNodeWithTag("agent-page").performTouchInput {
                click(Offset(80.dp.toPx(), 28.dp.toPx()))
            }
            compose.waitForIdle()
            compose.onNodeWithTag("agent-overview").assertExists()
        }
    }

    @Test
    fun `a new agent starts with its settings`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitText("Créer un agent")
        compose.onNodeWithText("Créer un agent").performClick()
        waitTag("agent-section-Identity")
        capture("agent-new")
        compose.onNodeWithText("Activité").assertDoesNotExist()
        compose.openAgentTab("Accès")
        compose.onNodeWithTag("agent-section-Projects").assertExists()
    }

    @Test
    fun `a page linked from the agents stays in their tab`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitTag("agent-row")
        compose.onNodeWithText("Designer").performClick()
        waitTag("agent-overview")
        compose.onNodeWithText("Règles utilisant cet agent").performScrollTo()
        compose.onNodeWithText("Gérer").performClick()
        waitSelected("Agents")
        compose.onNodeWithContentDescription("Fil").performClick()
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitSelected("Agents")
        // The open tab goes back one page at a time.
        compose.onNodeWithContentDescription("Agents").performClick()
        waitTag("agent-overview")
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `changing tabs never drops an unsaved agent`() = journey {
        fun tab(name: String) = compose.onNode(hasText(name) and isSelectable()).performClick()
        waitText("Choisir la pagination")
        tab("Agents")
        waitTag("agent-row")
        compose.onNodeWithText("Designer").performClick()
        waitTag("agent-overview")
        compose.openAgentTab("Réglages")
        compose.onNodeWithText("Identité & instructions").performScrollTo().performClick()
        waitField("Designer")
        compose
            .onNode(hasSetTextAction() and hasText("Designer"))
            .performTextReplacement("Atelier graphique")

        tab("Fil")
        waitText("Choisir la pagination")
        tab("Agents")
        waitField("Atelier graphique")

        // Leaving its section, then the agent itself, asks first.
        tab("Agents")
        waitTag("agent-overview")
        tab("Agents")
        waitText("Quitter sans enregistrer ?")
    }

    private fun openProject(name: String) {
        waitDescription("Espace")
        compose.onNodeWithContentDescription("Espace").performClick()
        waitTag("space")
        compose.onNodeWithText("Projets").performScrollTo().performClick()
        waitTag("projects")
        compose.onNode(hasText(name) and hasTestTag("project-row")).performClick()
        waitTag("project")
    }

    @Test
    fun `a project shows its conversations and starts one there`() =
        journey(
            feedChats =
                chats.map {
                    if (it.projectName == "Cairn") it.copy(projectId = manager.id)
                    else it.copy(projectId = site.id)
                }
        ) {
            openProject("Cairn")
            waitText("Refonte de l’application")
            compose.onNodeWithText("Choisir la pagination").assertDoesNotExist()
            compose.onNodeWithText("Agents avec accès").assertExists()
            // The designer only works on the other project.
            compose.onNodeWithText("Designer").assertDoesNotExist()
            capture("project-light")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose
                .onNode(
                    hasText("Cairn", substring = true) and
                        hasAnyAncestor(hasTestTag("composer-target"))
                )
                .assertExists()
            pressBack()
            waitTag("project")
            compose.onNodeWithText("Ouvrir dans le Fil").performClick()
            waitText("Refonte de l’application")
            waitSelected("Fil")
            compose.onNodeWithText("Choisir la pagination").assertDoesNotExist()
        }

    @Test
    fun `a focused row of espace stays clear of the floating bars`() {
        inputMode =
            object : InputModeManager {
                override val inputMode = InputMode.Keyboard

                override fun requestInputMode(inputMode: InputMode) = false
            }
        journey(claudeConnected = false) {
            waitDescription("Espace")
            compose.onNodeWithContentDescription("Espace").performClick()
            waitText("Compte Claude Code requis")
            fun row(name: String) = compose.onNode(hasText(name) and hasRequestFocusAction())
            fun focus(name: String): SemanticsNode {
                row(name).performSemanticsAction(SemanticsActions.RequestFocus)
                compose.waitForIdle()
                row(name).assertIsFocused()
                return row(name).fetchSemanticsNode()
            }
            val last = focus("Réglages")
            val dock = compose.onNodeWithTag("dock").fetchSemanticsNode().boundsInRoot
            assertTrue(last.positionInRoot.y + last.size.height <= dock.top + 1)
            val first = focus("Compte Claude Code requis")
            val header = compose.onNodeWithTag("installation-header").fetchSemanticsNode()
            assertTrue(first.positionInRoot.y >= header.boundsInRoot.bottom - 1)
        }
    }

    @Test
    fun `projects the server cannot list say so, then appear`() {
        listedProjects = null
        journey {
            waitDescription("Espace")
            compose.onNodeWithContentDescription("Espace").performClick()
            waitTag("space")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Projets") and hasText("Indisponible"))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Aucun dépôt autorisé").assertDoesNotExist()
            compose.onNodeWithText("Projets").performScrollTo().performClick()
            waitText("Projets indisponibles", substring = true)
            listedProjects = listOf(manager, site)
            pressBack()
            waitTag("space")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Projets") and hasText("Cairn, Site vitrine"))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            // The agents came with the first reading that failed: they are read again here.
            compose.onNodeWithText("Projets").performScrollTo().performClick()
            waitTag("projects")
            compose.onNode(hasText("Cairn") and hasTestTag("project-row")).performClick()
            waitTag("project")
            waitText("Agent principal")
            compose.onNodeWithContentDescription("Nouvelle conversation").assertExists()
        }
    }

    @Test
    @Config(qualifiers = "w360dp-h800dp-mdpi")
    fun `the theme moves under its name on a narrow phone`() = journey {
        waitDescription("Espace")
        compose.onNodeWithContentDescription("Espace").performClick()
        waitTag("space")
        compose.openSettingsFromSpace()
        waitTag("settings-home")
        val name = compose.onNodeWithText("Apparence").fetchSemanticsNode().boundsInRoot
        val choices = compose.onNodeWithTag("appearance").fetchSemanticsNode().boundsInRoot
        assertTrue(choices.top >= name.bottom)
        capture("settings-narrow")
    }

    @Test
    fun `a deleted project leads back to the list without it`() = journey {
        openProject("Cairn")
        compose.onNodeWithContentDescription("Plus d’actions").performClick()
        compose.onNodeWithText("Supprimer").performClick()
        waitText("Supprimer ce projet ?")
        compose.onNodeWithText("Confirmer").performClick()
        waitCall("DELETE", "/api/installations/fixture/api/projects/${manager.id}")
        waitTag("projects")
        compose.waitUntil(15000) {
            compose.onAllNodesWithTag("project-row").fetchSemanticsNodes().size == 1
        }
        compose.onNodeWithText("Site vitrine").assertExists()
    }

    /** The settings search is the one link from Espace to another tab. */
    private fun openAgentsFromSettings() {
        compose.openSettingsFromSpace()
        waitTag("settings-home")
        compose.onNodeWithContentDescription("Rechercher dans les réglages").performClick()
        waitTag("settings-search-input")
        compose.onNodeWithTag("settings-search-input").performTextInput("assistant modele")
        waitText("Liste et édition des agents")
        compose.onNodeWithText("Liste et édition des agents").performClick()
    }

    @Test
    fun `settings stay reachable after finding the agents by search`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Espace").performClick()
        waitTag("space")
        openAgentsFromSettings()
        waitSelected("Agents")
        waitTag("agent-row")
        // The tab comes back where it was left.
        compose.onNodeWithContentDescription("Espace").performClick()
        waitTag("settings-home")
        compose.onNodeWithContentDescription("Retour").performClick()
        waitTag("space")
        waitSelected("Espace")
    }

    @Test
    fun `a search result opens its agent, not the page left open in their tab`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitTag("agent-row")
        compose.onNodeWithText("Designer").performClick()
        waitTag("agent-overview")
        compose.onNodeWithText("Règles utilisant cet agent").performScrollTo()
        compose.onNodeWithText("Gérer").performClick()
        waitSelected("Agents")
        compose.onNodeWithContentDescription("Fil").performClick()
        waitText("Choisir la pagination")

        compose.onNodeWithContentDescription("Rechercher").performClick()
        compose.waitUntil(15000) {
            compose.onAllNodes(hasSetTextAction()).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasSetTextAction()).performTextInput("Agent princ")
        val result = hasText("Agent principal") and hasClickAction()
        compose.waitUntil(15000) {
            compose.onAllNodes(result).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onAllNodes(result).onLast().performClick()
        waitTag("agent-activity")
        compose.onAllNodesWithText("Agent principal").onFirst().assertExists()
        compose.onNodeWithContentDescription("Retour").performClick()
        waitTag("agent-row")
        waitSelected("Agents")
        // The tab now keeps the list; the page left open is one step back.
        compose.onNodeWithContentDescription("Fil").performClick()
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitTag("agent-row")
    }

    @Test
    fun `a member finds an agent the shown project hides`() {
        listedAgents =
            listOf(
                main,
                designer.copy(
                    name = "Veille",
                    access = checkNotNull(designer.access).copy(projects = listOf(manager.id)),
                ),
            )
        journey(usableAgents = listOf(main.id, designer.id)) {
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            compose.onNodeWithContentDescription("Rechercher").performClick()
            compose.onNodeWithTag("search-field").performTextInput("Veille")
            val result = hasText("Veille") and hasClickAction() and !hasSetTextAction()
            compose.waitUntil(15000) {
                compose.onAllNodes(result).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onAllNodes(result).onLast().performClick()
            waitDescription("Agents · Tous les projets")
            compose.onNodeWithText("Veille").assertExists()
        }
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `a link to the agents drops neither editor`() = journey {
        fun tab(name: String) = compose.onNode(hasText(name) and isSelectable()).performClick()
        fun rename(agent: String, name: String) {
            compose.onNodeWithText(agent).performClick()
            waitTag("agent-overview")
            compose.openAgentTab("Réglages")
            compose.onNodeWithText("Identité & instructions").performScrollTo().performClick()
            waitField(agent)
            compose.onNode(hasSetTextAction() and hasText(agent)).performTextReplacement(name)
        }
        waitText("Choisir la pagination")
        tab("Agents")
        waitTag("agent-row")
        rename("Designer", "Atelier graphique")
        tab("Espace")
        waitTag("space")
        openAgentsFromSettings()
        waitTag("agent-row")
        rename("Agent principal", "Chef")
        tab("Fil")
        waitText("Choisir la pagination")
        tab("Agents")
        waitField("Chef")

        tab("Agents")
        waitTag("agent-overview")
        tab("Agents")
        waitText("Quitter sans enregistrer ?")
        compose.onNodeWithText("Quitter").performClick()
        waitTag("agent-row")
        compose.runOnUiThread { pressBack() }
        waitField("Atelier graphique")
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `an older page of a new conversation follows its newer text`() = journey {
        fun tab(name: String) = compose.onNode(hasText(name) and isSelectable()).performClick()
        waitText("Choisir la pagination")
        tab("Agents")
        waitDescription("Discuter avec Agent principal")
        compose.onNodeWithContentDescription("Discuter avec Agent principal").performClick()
        waitTag("composer-target")
        compose.onNode(hasSetTextAction()).performTextInput("Version 1")
        tab("Fil")
        waitText("Choisir la pagination")

        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitField("Version 1")
        compose.onNode(hasSetTextAction()).performTextReplacement("Version 2")
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitText("Choisir la pagination")
        tab("Agents")
        waitField("Version 2")
        // It writes the draft again.
        compose.onNode(hasSetTextAction()).performTextReplacement("Version 3")
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitTag("agent-row")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitField("Version 3")
    }

    @Test
    fun `closing while the first message leaves neither moves the reader nor keeps it`() {
        val accept = java.util.concurrent.CountDownLatch(1)
        journey(accept = accept) { vm ->
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("Déjà envoyé")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall(
                "POST",
                "/api/installations/fixture/api/chats/7da5b743-0a48-5bb1-ae65-2edd832fe2ce/messages",
            )
            compose.onNodeWithContentDescription("Fermer").performClick()
            waitTag("fil")
            accept.countDown()
            compose.waitUntil(15000) { compose.runOnIdle { !vm.state.value.busy } }
            waitSelected("Fil")
            compose.runOnIdle { assertEquals(emptyList<String>(), kept(vm)) }
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose.onNodeWithText("Déjà envoyé").assertDoesNotExist()
        }
    }

    @Test
    fun `sending a kept message again stays in the conversation already created`() =
        journey(refused = java.util.concurrent.atomic.AtomicInteger(1)) { vm ->
            fun posts(end: String) =
                calls.filter { it.first == "POST" && it.second.endsWith(end) }.map { it.third }
            waitText("Choisir la pagination")
            compose.runOnIdle { vm.chatDrafts[newDraftKey()] = siteDraft("Page d’accueil") }
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("À renvoyer")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats/")
            compose.waitUntil(15000) { compose.runOnIdle { !vm.state.value.busy } }
            compose.onNodeWithContentDescription("Fermer").performClick()
            waitTag("fil")

            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitField("À renvoyer")
            // The other drafts stay within reach.
            compose.onNodeWithTag("new-conversation-draft").performClick()
            waitField("Page d’accueil")
            compose.onNodeWithTag("new-conversation-draft").performClick()
            waitField("À renvoyer")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                posts("/messages").size == 2
            }
            assertEquals(1, posts("/api/chats").size)
            val ids =
                posts("/messages").map {
                    wireJson.parseToJsonElement(it).jsonObject["id"]?.jsonPrimitive?.content
                }
            assertEquals(ids[0], ids[1])
        }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `a page left as its message goes out starts another conversation`() {
        val accept = java.util.concurrent.CountDownLatch(1)
        journey(accept = accept) { vm ->
            fun chats() = calls.count { it.first == "POST" && it.second.endsWith("/api/chats") }
            fun rail(name: String) = compose.onNode(hasText(name) and isSelectable()).performClick()
            waitText("Choisir la pagination")
            rail("Agents")
            waitDescription("Discuter avec Agent principal")
            compose.onNodeWithContentDescription("Discuter avec Agent principal").performClick()
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("Premier")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats/$CREATED/messages")

            // The message is accepted while the page is still fading out.
            compose.mainClock.autoAdvance = false
            rail("Fil")
            compose.mainClock.advanceTimeByFrame()
            accept.countDown()
            val limit = System.currentTimeMillis() + 15000
            while (vm.state.value.busy && System.currentTimeMillis() < limit) {
                org.robolectric.shadows.ShadowLooper.idleMainLooper()
                Thread.sleep(10)
            }
            compose.onAllNodesWithTag("composer-target").assertCountEquals(1)
            compose.mainClock.autoAdvance = true
            waitText("Choisir la pagination")

            rail("Agents")
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("Second")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                chats() == 2
            }
        }
    }

    /** Sends a first message the server refuses with a 409, then sends it again. */
    private fun sendAgain(
        reread: (String) -> Chat,
        check: (chats: Int, ids: List<String?>) -> Unit,
    ) {
        fun posts(end: String) =
            calls.filter { it.first == "POST" && it.second.endsWith(end) }.map { it.third }
        fun ids() =
            posts("/messages").map {
                wireJson.parseToJsonElement(it).jsonObject["id"]?.jsonPrimitive?.content
            }
        journey(
            refused = java.util.concurrent.atomic.AtomicInteger(1),
            refusal = 409,
            reread = { reread(ids().first().orEmpty()) },
        ) { vm ->
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("À renvoyer")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("GET", "/api/installations/fixture/api/chats/$CREATED")
            compose.waitUntil(15000) { compose.runOnIdle { !vm.state.value.busy } }
            compose.onNodeWithContentDescription("Envoyer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                posts("/messages").size == 2
            }
            check(posts("/api/chats").size, ids())
        }
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `a notification that shows the fil leaves the tabs as they are`() = journey {
        fun rail(name: String) = compose.onNode(hasText(name) and isSelectable())
        waitText("Choisir la pagination")
        rail("Agents").performClick()
        waitTag("agent-row")
        compose.runOnIdle { notification = INSTALLATION_NOTIFICATION_TARGET }
        waitText("Choisir la pagination")
        compose.onNodeWithText("Choisir la pagination").performClick()
        waitTag("chat-page:${chats.first().id}")
        rail("Fil").assertIsSelected()
        rail("Agents").performClick()
        waitTag("agent-row")
    }

    @Test
    fun `a share opens a new conversation it does not send, beside an unsent one`() =
        journey { vm ->
            waitText("Choisir la pagination")
            val context = ApplicationProvider.getApplicationContext<Application>()
            val photo = android.net.Uri.parse("content://photos/1")
            val gone = android.net.Uri.parse("content://photos/2")
            org.robolectric.Shadows.shadowOf(context.contentResolver)
                .registerInputStream(photo, java.io.ByteArrayInputStream(ByteArray(12)))
            org.robolectric.Shadows.shadowOf(context.contentResolver).registerInputStreamSupplier(
                gone
            ) {
                throw java.io.IOException("gone")
            }
            compose.runOnIdle {
                shared = SharedContent("Que vois-tu ?", listOf(photo, gone), "image/png")
            }
            waitTag("new-conversation")
            compose.onNode(hasSetTextAction()).assertTextContains("Que vois-tu ?")
            waitText("Lecture impossible", substring = true)
            assertEquals(1, vm.chatDrafts.values.single { it.kept }.attachments.size)

            compose.runOnIdle { shared = SharedContent("Autre chose") }
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasSetTextAction() and hasText("Autre chose"))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            // The first one is still there to pick up.
            waitText("Que vois-tu ?")
            assertTrue(calls.none { it.first == "POST" && it.second.endsWith("/messages") })
        }

    @Test
    fun `the widget and an agent's shortcut open a new conversation ready to type`() = journey {
        waitText("Choisir la pagination")
        compose.runOnIdle { notification = NEW_CHAT_TARGET + "widget/" }
        waitTag("new-conversation")
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasSetTextAction() and isFocused())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithContentDescription("Agent principal", substring = true).assertExists()
        compose.runOnIdle { notification = NEW_CHAT_TARGET + "shortcut/" + designer.id }
        compose.waitUntil(15000) { notification.isEmpty() }
        waitDescription("Agent : Designer")
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasSetTextAction() and isFocused())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    @Test
    fun `a shortcut to an agent no longer shared opens no other agent`() =
        journey(usableAgents = listOf(main.id)) { vm ->
            waitText("Choisir la pagination")
            compose.runOnIdle { notification = NEW_CHAT_TARGET + "shortcut/" + designer.id }
            compose.waitUntil(15000) { notification.isEmpty() }
            assertEquals("Cet agent n’est plus accessible.", vm.state.value.notice)
            compose.onNodeWithTag("new-conversation").assertDoesNotExist()
        }

    @Test
    fun `a shortcut opened before the agents load says when its own is gone`() {
        listedAgents = emptyList()
        journey { vm ->
            waitText("Refonte de l’application")
            compose.runOnIdle { notification = NEW_CHAT_TARGET + "shortcut/" + designer.id }
            // Without the list, the page opens after a while.
            compose.waitUntil(30000) {
                compose.mainClock.advanceTimeBy(1_000)
                notification.isEmpty()
            }
            waitTag("new-conversation")
            assertNull(vm.state.value.notice)

            listedAgents = listOf(main)
            compose.runOnIdle { vm.perform { refresh() } }
            waitDescription("Agent : ${main.name}")
            assertEquals("Cet agent n’est plus accessible.", vm.state.value.notice)
        }
    }

    @Test
    fun `only a working conversation offers to be followed`() = journey {
        val application = ApplicationProvider.getApplicationContext<Application>()
        org.robolectric.Shadows.shadowOf(application)
            .grantPermissions(android.Manifest.permission.POST_NOTIFICATIONS)
        waitText("Refonte de l’application")
        compose.onNodeWithText("Refonte de l’application").performClick()
        waitDescription("Panneau de la conversation")
        compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
        waitDescription("Suivre")
        compose.onNodeWithContentDescription("Suivre").performClick()
        compose.waitUntil(15000) {
            org.robolectric.Shadows.shadowOf(application).peekNextStartedService() != null
        }
        val started = org.robolectric.Shadows.shadowOf(application).nextStartedService
        assertEquals(chats[1].id, started.getStringExtra("chat"))
        assertEquals("fixture", started.getStringExtra("installation"))
        assertEquals("Agent principal · Refonte de l’application", started.getStringExtra("title"))

        compose.onNodeWithContentDescription("Conversations").performClick()
        compose.openDrawerTab("Fil")
        waitText("Répondre")
        compose.onNodeWithText("Répondre").performClick()
        waitDescription("Titre de la conversation : Choisir la pagination")
        compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
        waitDescription("Pause")
        compose.onNodeWithContentDescription("Suivre").assertDoesNotExist()
    }

    @Test
    fun `filtering the fil reports neither a project nor a title`() = journey { vm ->
        waitText("Choisir la pagination")
        val client = OkHttpClient()
        try {
            Analytics.configure(
                vm.state.value.origin.toHttpUrl(),
                PostHogOptions(apiKey = "fixture"),
                client,
            )
            compose
                .onNodeWithTag("fil-filters")
                .onChildren()
                .filterToOne(hasText("Récentes"))
                .performClick()
            waitText("Relecture de la PR")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            compose.waitForIdle()
            Analytics.client.flushNow()

            val sent =
                calls
                    .filter { "/analytics/posthog/batch" in it.second }
                    .flatMap {
                        wireJson.parseToJsonElement(it.third).jsonObject["batch"]!!.jsonArray
                    }
                    .map { it.jsonObject }
                    .associate {
                        it["event"]!!.jsonPrimitive.content to it["properties"]!!.jsonObject
                    }
            assertEquals("recent", sent["fil_filtered"]!!["section"]!!.jsonPrimitive.content)
            assertEquals("true", sent["fil_project_filtered"]!!["filtered"]!!.jsonPrimitive.content)
            val payload = sent.values.joinToString()
            listOf(site.id, site.name, "Relecture de la PR").forEach {
                assertFalse(it, it in payload)
            }
        } finally {
            Analytics.client.close()
        }
    }

    @Test
    fun `a recent pair starts the conversation with its agent and project`() =
        journey(
            feedChats =
                chats.mapIndexed { index, chat ->
                    if (index == 0) chat.copy(projectId = site.id) else chat
                }
        ) {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitDescription("Récent : Designer · Site vitrine")
            compose.onNodeWithContentDescription("Récent : Designer · Site vitrine").performClick()
            compose.onNode(hasSetTextAction()).performTextInput("Bonjour")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats")
            val sent =
                calls
                    .first { it.first == "POST" && it.second.endsWith("/api/chats") }
                    .third
                    .let {
                        wireJson.parseToJsonElement(it).jsonObject
                    }
            assertEquals(designer.id, sent["agentId"]?.jsonPrimitive?.content)
            assertEquals(site.id, sent["projectId"]?.jsonPrimitive?.content)
        }

    @Test
    fun `a conversation shows how many others are to read`() =
        journey(
            feedChats =
                chats +
                    Chat(
                        id = CREATED,
                        title = "Bilan",
                        agentName = "Agent principal",
                        unread = true,
                        status = "succeeded",
                        execution =
                            ConversationExecution(
                                chatId = CREATED,
                                status = "succeeded",
                                finishedAt = now - 30_000,
                            ),
                        updatedAt = now - 30_000,
                    )
        ) {
            waitText("Choisir la pagination")
            compose.onNodeWithText("Choisir la pagination").performClick()
            waitTag("chat-page:${chats.first().id}")
            waitDescription("Conversations")
            waitDescription("1 à lire")
        }

    @Test
    fun `an agent added elsewhere is there when its page opens`() = journey {
        waitText("Choisir la pagination")
        listedAgents = listedAgents + designer.copy(id = CREATED, name = "Ajouté ailleurs")
        compose.onNodeWithContentDescription("Agents").performClick()
        waitText("Ajouté ailleurs")
    }

    @Test
    fun `a message whose conversation was deleted starts another`() =
        sendAgain({ Chat(id = CREATED, lifecycle = "deleted") }) { chats, ids ->
            assertEquals(2, chats)
            assertEquals(2, ids.distinct().size)
        }

    @Test
    fun `a message returned unsent goes out again as a new one`() =
        sendAgain({
            Chat(
                id = CREATED,
                lifecycle = "active",
                messages = listOf(ChatMessage(id = it, status = "cancelled", returnedTo = "me")),
            )
        }) { chats, ids ->
            assertEquals(1, chats)
            assertEquals(2, ids.distinct().size)
        }

    @Test
    fun `a message whose delivery is unconfirmed keeps its identifier`() =
        sendAgain({
            Chat(
                id = CREATED,
                lifecycle = "active",
                messages = listOf(ChatMessage(id = it, status = "cancelled")),
            )
        }) { chats, ids ->
            assertEquals(1, chats)
            assertEquals(1, ids.distinct().size)
        }

    @Test
    fun `turning the phone during the first send still opens its conversation`() {
        val accept = java.util.concurrent.CountDownLatch(1)
        val restoration = StateRestorationTester(compose)
        journey(accept = accept, restoration = restoration) { vm ->
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("Déjà envoyé")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats/$CREATED/messages")
            restoration.emulateSavedInstanceStateRestore()
            waitTag("composer-target")
            accept.countDown()
            waitCall("GET", "/api/installations/fixture/api/chats/$CREATED/stream")
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("composer-target").fetchSemanticsNodes().isEmpty()
            }
            compose.runOnIdle { assertEquals(emptyList<String>(), kept(vm)) }
        }
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `a page closed while its conversation is created sends again in it`() {
        val accept = java.util.concurrent.CountDownLatch(1)
        journey(create = accept, refused = java.util.concurrent.atomic.AtomicInteger(1)) { vm ->
            fun posts(end: String) =
                calls.filter { it.first == "POST" && it.second.endsWith(end) }.map { it.third }
            fun rail(name: String) = compose.onNode(hasText(name) and isSelectable()).performClick()
            waitText("Choisir la pagination")
            rail("Agents")
            waitDescription("Discuter avec Agent principal")
            compose.onNodeWithContentDescription("Discuter avec Agent principal").performClick()
            waitTag("composer-target")
            compose.onNode(hasSetTextAction()).performTextInput("À renvoyer")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats")
            rail("Fil")
            waitText("Choisir la pagination")
            accept.countDown()
            compose.waitUntil(15000) { compose.runOnIdle { !vm.state.value.busy } }

            rail("Agents")
            waitField("À renvoyer")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                posts("/messages").size == 2
            }
            assertEquals(1, posts("/api/chats").size)
            val ids =
                posts("/messages").map {
                    wireJson.parseToJsonElement(it).jsonObject["id"]?.jsonPrimitive?.content
                }
            assertEquals(ids[0], ids[1])
        }
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `rules opened from a conversation stay in their tab`() = journey {
        fun rail(name: String) = compose.onNode(hasText(name) and isSelectable()).performClick()
        waitText("Refonte de l’application")
        compose.onNodeWithText("Refonte de l’application").performClick()
        waitDescription("Conversations")
        compose.onNodeWithContentDescription("Conversations").performClick()
        waitTag("conversation-list-drawer")
        compose.openDrawerTab("Règles")
        waitText("Sauvegarde de nuit")
        compose.onNodeWithText("Toutes 1").performClick()
        waitText("Actives")
        rail("Fil")
        waitText("Choisir la pagination")
        rail("Règles")
        waitText("Actives")
        compose.runOnUiThread { pressBack() }
        waitText("Choisir la pagination")
    }

    @Test
    fun `the rules tab gives the coming days, every rule by state and the page of each`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Demain")
            val list = compose.onNodeWithTag("rules")
            compose.onNodeWithText("À corriger").assertExists()
            compose.onNodeWithText("Limite horaire atteinte").assertExists()
            capture("rules-week")
            list.performScrollToNode(hasText("À chaque événement"))
            list.performScrollToNode(hasText("Relire chaque nouvelle PR"))
            // Only the days to come and the events: a stopped rule waits on the other tab.
            compose.onNodeWithText("Nettoyage des branches").assertDoesNotExist()

            list.performScrollToIndex(0)
            compose.onNodeWithText("Toutes 6").performClick()
            waitText("Actives")
            capture("rules-all")
            list.performScrollToNode(hasText("Nettoyage des branches"))
            compose.onNodeWithText("Arrêtées").assertExists()

            compose.onNodeWithTag("rules-scope").performClick()
            compose.onNodeWithText("Les miennes").performClick()
            waitDescription("Règles · Les miennes")
            compose.onNodeWithText("Nettoyage des branches").assertDoesNotExist()
            compose.onNodeWithText("Veille des dépendances").performScrollTo().performClick()

            waitTag("rule-detail")
            waitText("Terminé en 11 min")
            compose.onNodeWithText("Chaque lundi", substring = true).assertExists()
            capture("rule-detail")
            waitText("3 exécutions · 1 en échec", substring = true)
            compose
                .onNodeWithText("Aucune conversation de la règle ne travaille encore")
                .performScrollTo()
                .assertIsDisplayed()
            compose.onNodeWithText("Démarrer une conversation").assertExists()
            capture("rule-steps")
            compose
                .onNodeWithText("1 lancement ignoré", substring = true)
                .performScrollTo()
                .assertIsDisplayed()
            capture("rule-runs")
            compose.onNodeWithText("Voir le code").performScrollTo().performClick()
            waitText("Code")
            capture("rule-code")
            compose.runOnUiThread { pressBack() }
            waitTag("rule-detail")
            compose.runOnUiThread { pressBack() }
            // Back on the same rules as before.
            waitText("Actives")
            waitDescription("Règles · Les miennes")
        }
    }

    @Test
    fun `an installation not updated yet shows a rule without its last days`() {
        otherRules = ruleSections()
        knowsRuns = false
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Veille des dépendances")
            compose.onNodeWithText("Veille des dépendances").performClick()
            waitText("Terminé en 11 min")
            waitCall("GET", "/api/installations/fixture/api/hook-rules/runs")
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("30 derniers jours").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithText("Ce qui se passe").assertExists()
            compose
                .onNodeWithText("n’ont pas pu être chargées", substring = true)
                .assertDoesNotExist()
        }
    }

    @Test
    fun `a rule that no longer opens says so and leaves the list one step back`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Réponses aux avis")
            // The fixture answers this rule with a refusal.
            compose.onNodeWithText("Réponses aux avis").performClick()
            waitText("Règle introuvable.")
            compose.onNodeWithTag("dock").assertDoesNotExist()
            compose.onNodeWithContentDescription("Retour").performClick()
            waitText("Demain")
        }
    }

    @Test
    fun `saving a rule returns to it and then to the list it was opened from`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Toutes 6")
            compose.onNodeWithText("Toutes 6").performClick()
            waitText("Veille des dépendances")
            compose.onNodeWithText("Veille des dépendances").performClick()
            waitText("Modifier")
            compose.onNodeWithText("Modifier").performClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasTestTag("rule-save") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithTag("rule-save").performClick()
            waitTag("rule-detail")
            compose.onNodeWithTag("dock").assertDoesNotExist()
            compose.runOnUiThread { pressBack() }
            waitText("Actives")
            waitTag("dock")

            // An alert about a rule also opens above the list.
            compose.runOnUiThread { notification = RULE_NOTIFICATION_TARGET_PREFIX + "deps" }
            waitTag("rule-detail")
            compose.runOnUiThread { pressBack() }
            waitText("Actives")
        }
    }

    @Test
    fun `a schedule being written survives the loss of its agent`() {
        otherRules = ruleSections()
        val restoration = StateRestorationTester(compose)
        journey(restoration = restoration) {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Créer")
            compose.onNodeWithText("Créer").performClick()
            waitText("Programmer un agent")
            compose.onNodeWithText("Programmer un agent").performClick()
            waitTag("rule-schedule")
            compose.onNodeWithText("Nom").performTextInput("Veille")
            compose.onNodeWithText("Agent principal").performScrollTo().performClick()
            compose.onNodeWithText("Designer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Agent principal").fetchSemanticsNodes().isEmpty()
            }

            schedulable = listOf(main)
            restoration.emulateSavedInstanceStateRestore()
            waitText("Agent principal")
            compose.onNodeWithText("Veille").assertExists()
            compose.onNodeWithText("Designer").assertDoesNotExist()
        }
    }

    @Test
    fun `an alert opened over a rule leaves both without the dock`() {
        otherRules = ruleSections()
        journey {
            fun settled() {
                compose.waitUntil(15000) {
                    compose.onAllNodesWithTag("rules-screen").fetchSemanticsNodes().size == 1
                }
                compose.waitForIdle()
                compose.onNodeWithTag("dock").assertDoesNotExist()
            }
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Réponses aux avis")
            compose.onNodeWithText("Réponses aux avis").performClick()
            waitText("Règle introuvable.")
            compose.runOnUiThread { notification = RULE_NOTIFICATION_TARGET_PREFIX + "deps" }
            waitTag("rule-detail")
            settled()
            compose.runOnUiThread { pressBack() }
            waitText("Règle introuvable.")
            settled()
        }
    }

    @Test
    fun `a switch that fails says so wherever the rules are scrolled`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Toutes 6")
            compose.onNodeWithText("Toutes 6").performClick()
            waitText("Actives")
            val rule = hasContentDescription("Activer Nettoyage des branches")
            compose.onNodeWithTag("rules").performScrollToNode(rule)
            compose.onNode(rule).performClick()
            waitText("Limite de règles atteinte.")
            compose.onNodeWithText("Limite de règles atteinte.").assertIsDisplayed()
        }
    }

    @Test
    @Config(qualifiers = "w731dp-h700dp-mdpi")
    fun `a rule keeps the rail beside it on a small tablet`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            fun rail() =
                compose.onAllNodes(hasText("Règles") and isSelectable()).fetchSemanticsNodes().size
            compose.onNode(hasText("Règles") and isSelectable()).performClick()
            waitText("Veille des dépendances")
            compose.onNodeWithText("Veille des dépendances").performClick()
            waitTag("rule-detail")
            repeat(5) {
                compose.waitForIdle()
                assertEquals(1, rail())
            }
        }
    }

    @Test
    fun `the dock stays away when a back gesture returns to a rule`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Veille des dépendances")
            compose.onNodeWithText("Veille des dépendances").performClick()
            waitText("Voir la conversation en cause")
            compose.onNodeWithText("Voir la conversation en cause").performScrollTo().performClick()
            waitDescription("Conversations")
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("rule-detail").fetchSemanticsNodes().isEmpty()
            }
            compose.runOnUiThread { backGesture() }
            // The rule already shows below the page being swiped away.
            waitTag("rule-detail")
            compose.runOnUiThread { pressBack() }
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription("Conversations")
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            compose.waitForIdle()
            compose.onNodeWithTag("dock").assertDoesNotExist()
        }
    }

    @Test
    fun `a rule is created from a schedule or from its code`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Créer")
            compose.onNodeWithText("Créer").performClick()
            waitText("Programmer un agent")
            capture("rule-create")
            compose.onNodeWithText("Programmer un agent").performClick()
            waitTag("rule-schedule")
            compose.onNodeWithText("Chaque semaine").performClick()
            compose.onNodeWithText("Nom").performTextInput("Veille")
            capture("rule-schedule")
            compose.onNodeWithText("Créer la règle").performScrollTo().assertIsNotEnabled()
            compose.onNodeWithText("Brief").performScrollTo().performTextInput("Vérifie tout.")
            compose.onNodeWithText("Créer la règle").performScrollTo().assertIsEnabled()
            compose.runOnUiThread { pressBack() }
            waitText("Créer")
            compose.onNodeWithText("Créer").performClick()
            waitText("Écrire une règle")
            compose.onNodeWithText("Écrire une règle").performClick()
            waitTag("rule-code")
            capture("rule-editor")
        }
    }

    @Test
    fun `a rule is set with fields, and its words reach the main agent`() {
        otherRules = ruleSections()
        journey {
            fun ready(value: Boolean) =
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(
                            hasTestTag("rule-save") and if (value) isEnabled() else isNotEnabled()
                        )
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Règles").performClick()
            waitText("Créer")
            compose.onNodeWithText("Créer").performClick()
            waitText("Écrire une règle")
            compose.onNodeWithText("Écrire une règle").performClick()
            waitText("Choisir un agent")
            waitText("Choisissez l’agent d’exécution", substring = true)
            compose.onNodeWithText("Choisir un agent").performScrollTo().performClick()
            compose.onNodeWithText("Designer").performClick()
            ready(true)

            compose.onNodeWithText("Chaque semaine").performScrollTo().performClick()
            compose.onNodeWithText("Description").performScrollTo().performTextInput("Le lundi.")
            val limit = compose.onNodeWithTag("rule-limit-triggeringsPerHour")
            limit.performScrollTo().performTextClearance()
            waitText("nombres entiers", substring = true)
            ready(false)
            capture("rule-settings")
            limit.performTextInput("12")
            ready(true)
            val sent =
                calls
                    .last { it.second.endsWith("/hook-rules/validate") }
                    .third
                    .let {
                        wireJson.parseToJsonElement(it).obj("definition")
                    }
            assertEquals("Le lundi.", sent.text("description"))
            assertEquals(designer.id, sent.text("executionAgentId"))
            assertEquals("12", sent.obj("limits").text("triggeringsPerHour"))
            assertEquals("0 9 * * 1", sent.obj("trigger").text("cron"))

            compose.onNodeWithTag("rule-ask").performScrollTo().performTextInput("trie les mails")
            compose.onNodeWithContentDescription("Confier à l’agent principal").performClick()
            waitField("Crée une règle : trie les mails")
            capture("rule-asked")
            compose.runOnUiThread { pressBack() }
            // The rule being written waits below, as it was left.
            waitTag("rule-code")
            // Its settings come with the catalog, which is read again.
            waitField("Le lundi.")
        }
    }

    @Test
    fun `the search finds a rule and comes back from it`() {
        otherRules = ruleSections()
        journey {
            waitText("Choisir la pagination")
            compose.onNodeWithContentDescription("Rechercher").performClick()
            waitCall("GET", "/api/installations/fixture/api/hook-rules")
            compose.onNode(hasSetTextAction()).performTextInput("dépendances")
            waitText("Veille des dépendances")
            compose.onNodeWithText("Veille des dépendances").performClick()
            waitTag("rule-detail")
            compose.onNodeWithContentDescription("Retour").performClick()
            waitText("Veille des dépendances")
            compose.onNodeWithTag("rule-detail").assertDoesNotExist()
        }
    }

    @Test
    fun `tapping the fil on the fil leaves it as it is`() = journey {
        waitText("Choisir la pagination")
        compose
            .onNodeWithTag("fil-filters")
            .onChildren()
            .filterToOne(hasText("Récentes"))
            .performClick()
        waitText("Relecture de la PR")
        repeat(2) { compose.onNodeWithContentDescription("Fil").performClick() }
        compose.onNodeWithText("Relecture de la PR").assertExists()
        compose.onNodeWithTag("fil-section-needs_you").assertDoesNotExist()
    }

    private fun kept(vm: CairnViewModel) = vm.chatDrafts.values.filter { it.kept }.map { it.text }

    @Test
    fun `the actions of a conversation without account still open it`() =
        journey(
            feedChats =
                listOf(
                    chats
                        .first()
                        .copy(pendingQuestions = 0, status = "running", accountRequired = "claude")
                )
        ) {
            waitText("Reconnecter")
            compose.onNodeWithText("Choisir la pagination").performTouchInput { longClick() }
            waitTag("fil-actions")
            compose.onNodeWithText("Ouvrir la conversation").performScrollTo().performClick()
            waitDescription("Titre de la conversation : Choisir la pagination")
        }

    @Test
    @Config(qualifiers = "w780dp-h320dp-land-mdpi")
    fun `every tab fits beside a phone on its side`() = journey {
        waitTag("fil")
        for (tab in listOf("Fil", "Agents", "Règles", "Espace")) compose
            .onNode(hasText(tab) and isSelectable())
            .assertIsDisplayed()
            .assertHeightIsAtLeast(48.dp)
        compose.onNode(hasText("Espace") and isSelectable()).performClick()
        waitTag("space")
    }

    @Test
    fun `a suspended conversation does not look at work`() =
        journey(
            feedChats =
                listOf(
                    chats[1].copy(
                        suspendedByExclusive =
                            build.cairn.contracts.ExclusiveReservation(
                                id = "reservation",
                                nodeId = "node",
                                ownerChatId = "owner",
                                reason = "Build",
                                state = "acquired",
                            )
                    )
                )
        ) {
            waitText("Refonte de l’application")
            compose.onNodeWithText("Refonte de l’application").performClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(
                        hasStateDescription("Suspendue (exclusivité)") and
                            hasAnyAncestor(hasTestTag("conversation-header")),
                        useUnmergedTree = true,
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithContentDescription("Panneau de la conversation")
                .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.StateDescription))
        }

    @Test
    fun `the draft written last comes back first`() = journey { vm ->
        waitText("Choisir la pagination")
        fun main(text: String) =
            build.cairn.app.data.ChatDraft(
                text = text,
                target = build.cairn.app.data.ConversationTarget(main.id, ""),
            )
        compose.runOnIdle {
            vm.chatDrafts["new:1"] = main("Premier")
            vm.chatDrafts["new:2"] = main("Second")
        }
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitField("Second")
        compose.onNodeWithTag("new-conversation-draft").performClick()
        waitField("Premier")
        compose.onNode(hasSetTextAction()).performTextReplacement("Premier, repris")
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitField("Premier, repris")
    }

    @Test
    fun `closing twice in a row keeps the page behind`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("composer-target")
        compose.mainClock.autoAdvance = false
        val close =
            compose
                .onNodeWithContentDescription("Fermer")
                .fetchSemanticsNode()
                .config[androidx.compose.ui.semantics.SemanticsActions.OnClick]
                .action!!
        compose.runOnUiThread {
            close()
            close()
        }
        compose.mainClock.autoAdvance = true
        waitSelected("Fil")
        waitText("Choisir la pagination")
    }

    private val manyQuestions =
        List(30) {
            Chat(
                id = "question-$it",
                title = "Question $it",
                agentId = designer.id,
                pendingQuestions = 1,
                updatedAt = now - it * 60_000,
            )
        }

    @Test
    fun `a focused row stays between the header and the dock`() {
        // Rows only take the focus of a keyboard.
        inputMode =
            object : InputModeManager {
                override val inputMode = InputMode.Keyboard

                override fun requestInputMode(inputMode: InputMode) = false
            }
        journey(feedChats = manyQuestions) {
            fun bounds(tag: String) = compose.onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot
            fun question(index: Int) =
                compose.onNode(hasText("Question $index") and hasRequestFocusAction())
            waitText("Question 0")
            val dock = bounds("dock")
            val behind =
                (0 until 30).first {
                    val row =
                        compose.onAllNodes(hasText("Question $it") and hasRequestFocusAction())
                    row.fetchSemanticsNodes().firstOrNull()?.let { node ->
                        node.positionInRoot.y + node.size.height > dock.top + 1
                    } ?: false
                }
            question(behind).performSemanticsAction(SemanticsActions.RequestFocus)
            compose.waitForIdle()
            question(behind).assertIsFocused()
            val low = question(behind).fetchSemanticsNode()
            assertTrue(low.positionInRoot.y + low.size.height <= bounds("dock").top + 1)

            compose.onNodeWithTag("fil").performScrollToIndex(12)
            compose.waitForIdle()
            val header = bounds("fil-header")
            val above =
                (0 until 30).first {
                    compose
                        .onAllNodes(hasText("Question $it") and hasRequestFocusAction())
                        .fetchSemanticsNodes()
                        .firstOrNull()
                        ?.let { node -> node.positionInRoot.y + node.size.height > 0 } ?: false
                }
            question(above).performSemanticsAction(SemanticsActions.RequestFocus)
            compose.waitForIdle()
            question(above).assertIsFocused()
            assertTrue(question(above).fetchSemanticsNode().positionInRoot.y >= header.bottom - 1)
        }
    }

    @Test
    @Config(qualifiers = "w640dp-h900dp-mdpi")
    fun `a press between the header controls opens nothing and the dock is centred`() =
        journey(feedChats = manyQuestions) {
            waitText("Question 0")
            val page = compose.onNodeWithTag("fil").fetchSemanticsNode().boundsInRoot
            val dock = compose.onNodeWithTag("dock").fetchSemanticsNode().boundsInRoot
            assertEquals(page.center.x, dock.center.x, 1f)

            compose.onNodeWithTag("fil").performScrollToIndex(12)
            val header = compose.onNodeWithTag("fil-header").fetchSemanticsNode().boundsInRoot
            compose.onNodeWithTag("fil-header").performTouchInput {
                click(Offset(width * .2f, header.height / 2))
            }
            compose.waitForIdle()
            compose.onNodeWithTag("fil-header").assertExists()
            waitSelected("Fil")
            // A screen reader reads the header first, although it is drawn over the list.
            compose
                .onNodeWithTag("fil-header")
                .assert(SemanticsMatcher.expectValue(SemanticsProperties.TraversalIndex, -1f))
        }

    @Test
    fun `the dock field folds while the fil scrolls down and comes back`() =
        journey(
            feedChats =
                List(30) {
                    Chat(
                        id = "question-$it",
                        title = "Question $it",
                        agentId = designer.id,
                        pendingQuestions = 1,
                        projectId = site.id.takeIf { _ -> it == 0 },
                        updatedAt = now - it * 60_000,
                    )
                }
        ) {
            fun field() =
                compose
                    .onAllNodesWithContentDescription("Nouvelle conversation")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            waitText("Question 0")
            compose.onNodeWithTag("fil").performTouchInput { swipeUp() }
            compose.waitUntil(15000) { !field() }
            compose.onNodeWithTag("fil").performTouchInput { swipeDown() }
            compose.waitUntil(15000) { field() }

            // A list too short to scroll never leaves without its field.
            compose.onNodeWithTag("fil").performTouchInput { swipeUp() }
            compose.waitUntil(15000) { !field() }
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            compose.waitUntil(15000) { field() }
            compose.onNodeWithText("Question 0").assertExists()
        }

    @Test
    fun `a message for a deleted agent opens with another one`() = journey { vm ->
        waitText("Choisir la pagination")
        compose.runOnIdle {
            vm.chatDrafts[newDraftKey()] =
                build.cairn.app.data.ChatDraft(
                    text = "Ne pas perdre",
                    target = build.cairn.app.data.ConversationTarget("gone", ""),
                )
        }
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("new-conversation-draft")
        compose.onNodeWithTag("new-conversation-draft").performClick()
        waitField("Ne pas perdre")
        waitDescription("Agent : Agent principal")
    }

    @Test
    @Config(qualifiers = "w900dp-h700dp-mdpi")
    fun `the rail never writes one unsent message over another`() = journey { vm ->
        val designer = newDraftKey()
        waitText("Choisir la pagination")
        compose.runOnIdle {
            vm.chatDrafts[designer] = siteDraft("Message B")
        }
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("new-conversation-draft")
        compose.onNode(hasSetTextAction()).performTextInput("Message A")
        compose.onNodeWithTag("new-conversation-draft").performClick()
        waitField("Message B")

        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitField("Message A")
        compose.runOnIdle { assertEquals("Message B", vm.chatDrafts[designer]?.text) }
    }

    private fun siteDraft(text: String) =
        build.cairn.app.data.ChatDraft(
            text = text,
            target = build.cairn.app.data.ConversationTarget(designer.id, site.id),
        )

    @Test
    fun `an agent chosen from its page keeps the message meant for another one aside`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("composer-target")
        compose.onNode(hasSetTextAction()).performTextInput("Pour le designer")
        compose.onNodeWithContentDescription("Agent : Agent principal").performClick()
        compose.onNodeWithText("Designer").performClick()
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitText("Choisir la pagination")

        compose.onNodeWithContentDescription("Agents").performClick()
        waitDescription("Discuter avec Agent principal")
        compose.onNodeWithContentDescription("Discuter avec Agent principal").performClick()
        waitDescription("Agent : Agent principal")
        compose.onNodeWithTag("new-conversation-draft").assertTextContains("Pour le designer")
        compose.onNodeWithTag("new-conversation-draft").performClick()
        waitField("Pour le designer")
        compose.onNodeWithContentDescription("Agent : Designer").assertExists()
        compose.onNodeWithContentDescription("Fermer").performClick()
        waitSelected("Agents")
    }

    @Test
    fun `a message for an agent no longer allowed opens with an allowed one`() =
        journey(usableAgents = listOf(designer.id)) { vm ->
            waitText("Choisir la pagination")
            compose.runOnIdle {
                vm.chatDrafts[newDraftKey()] =
                    build.cairn.app.data.ChatDraft(
                        text = "Ne pas perdre",
                        target = build.cairn.app.data.ConversationTarget(main.id, manager.id),
                        created = "conversation-of-the-old-agent",
                    )
            }
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            waitTag("new-conversation-draft")
            compose.onNodeWithTag("new-conversation-draft").performClick()
            waitField("Ne pas perdre")
            waitDescription("Agent : Designer")
            waitDescription("Projet : Tous les projets")
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitCall("POST", "/api/installations/fixture/api/chats/7da5b743")
            assertEquals(1, calls.count { it.first == "POST" && it.second.endsWith("/api/chats") })
        }

    @Test
    fun `a project keeps the question a member answers through another project`() =
        journey(
            usableAgents = listOf(designer.id),
            feedChats =
                listOf(
                    Chat(
                        id = "parent",
                        title = "Refaire le site",
                        agentId = designer.id,
                        projectId = site.id,
                        updatedAt = now,
                    ),
                    Chat(
                        id = "child",
                        title = "Exposer l’API",
                        agentId = main.id,
                        projectId = manager.id,
                        pendingQuestions = 1,
                        updatedAt = now,
                        requester =
                            build.cairn.contracts.ChatRequester(
                                chatId = "parent",
                                title = "Refaire le site",
                            ),
                    ),
                ),
        ) {
            waitText("Répondre")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Cairn") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Cairn")
            compose.onNodeWithTag("fil-section-needs_you").assertExists()
            compose.onNodeWithText("Répondre").assertExists()
        }

    @Test
    fun `changing the agent keeps a project it may use`() =
        journey(feedChats = chats.map { it.copy(projectId = site.id) }) {
            waitText("Refonte de l’application")
            compose.onNodeWithTag("fil-project").performClick()
            waitTag("fil-projects")
            compose
                .onNode(hasText("Site vitrine") and hasAnyAncestor(hasTestTag("fil-projects")))
                .performClick()
            waitDescription("Fil · Site vitrine")
            compose.onNodeWithContentDescription("Agents").performClick()
            waitDescription("Discuter avec Agent principal")
            compose.onNodeWithContentDescription("Discuter avec Agent principal").performClick()
            waitTag("composer-target")
            compose.onNodeWithContentDescription("Agent : Agent principal").performClick()
            compose.onNodeWithText("Designer").performClick()
            compose.onNodeWithContentDescription("Agent : Designer").assertExists()
            compose
                .onNode(
                    hasContentDescription("Projet : Site vitrine") and
                        hasAnyAncestor(hasTestTag("composer-target"))
                )
                .assertExists()
        }

    private fun waitField(text: String) =
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasSetTextAction() and hasText(text))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

    private fun waitSelected(tab: String) =
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasContentDescription(tab) and isSelected())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

    @Test
    fun `new conversation chooses the agent and project on screen`() = journey {
        waitText("Choisir la pagination")
        compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
        waitTag("composer-target")
        compose.onNodeWithTag("new-conversation-target").assertDoesNotExist()
        // The main agent may use every project.
        compose.onNodeWithContentDescription("Projet : Tous les projets").performClick()
        compose.onNodeWithTag("new-conversation-target").assertExists()
        compose.onNodeWithText("Cairn").assertExists()
        compose.onNodeWithContentDescription("Agent : Agent principal").performClick()
        compose.onNodeWithText("Designer").performClick()
        // The designer's access policy only allows the site project.
        compose.onNodeWithContentDescription("Projet : Tous les projets").performClick()
        compose.onNodeWithText("Cairn").assertDoesNotExist()
        compose.onNodeWithText("Site vitrine").performClick()
        // The project ends the choice; the composer keeps showing it.
        compose.onNodeWithTag("new-conversation-target").assertDoesNotExist()
        compose.onNodeWithContentDescription("Agent : Designer").assertExists()
        compose
            .onNode(
                hasContentDescription("Projet : Site vitrine") and
                    hasAnyAncestor(hasTestTag("composer-target"))
            )
            .assertExists()
        compose.onNode(hasSetTextAction()).performTextInput("Préparer la nouvelle page d’accueil")
        capture("new-conversation-light")
        compose.onNodeWithContentDescription("Envoyer").performClick()
        waitCall("POST", "/api/installations/fixture/api/chats")
        val created =
            wireJson
                .parseToJsonElement(
                    calls
                        .first {
                            it.first == "POST" &&
                                it.second == "/api/installations/fixture/api/chats"
                        }
                        .third
                )
                .jsonObject
        assertEquals(
            "23fd6447-79ef-5b16-9e92-4e5efcc9a72d",
            created["agentId"]?.jsonPrimitive?.content,
        )
        assertEquals(
            "e11e98cf-45bf-5364-83b7-7606435a2154",
            created["projectId"]?.jsonPrimitive?.content,
        )
        waitCall(
            "POST",
            "/api/installations/fixture/api/chats/7da5b743-0a48-5bb1-ae65-2edd832fe2ce/messages",
        )
        val message =
            wireJson
                .parseToJsonElement(
                    calls
                        .first {
                            it.second ==
                                "/api/installations/fixture/api/chats/7da5b743-0a48-5bb1-ae65-2edd832fe2ce/messages"
                        }
                        .third
                )
                .jsonObject
        assertEquals("Préparer la nouvelle page d’accueil", message["text"]?.jsonPrimitive?.content)
        assertEquals("claude", message["provider"]?.jsonPrimitive?.content)
    }

    @Test
    fun `settings groups owner resources and opens the existing destinations`() =
        journey(claudeConnected = false) {
            waitDescription("Espace")
            compose.onNodeWithContentDescription("Espace").performClick()
            waitText("Compte Claude Code requis")
            waitText("64 %", substring = true)
            waitText("1 compte IA", substring = true)
            compose.onNodeWithText("Avec quoi vos agents travaillent").assertExists()
            capture("space-light")
            compose.openSettingsFromSpace()
            waitTag("settings-home")
            compose.onNodeWithText("Installation").performScrollTo().assertExists()
            compose.onNodeWithText("Cet appareil").performScrollTo().assertExists()
            capture("settings-light")
            compose.onNodeWithText("Notifications").performScrollTo().performClick()
            waitText("Notifications push")
            compose.onNodeWithContentDescription("Retour").performClick()
            waitTag("settings-home")
            compose.onNodeWithText("Compte Cairn").performScrollTo().performClick()
            waitText("Confirmer mon identité")
            compose.onNodeWithContentDescription("Retour").performClick()
            waitTag("settings-home")
            compose.onNodeWithText("Clair").performScrollTo().performClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Clair") and isSelected())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Assistants et jetons").performScrollTo().performClick()
            waitText("Autoriser un assistant")
            compose.onNodeWithContentDescription("Retour").performClick()
            waitTag("settings-home")
            compose.onNodeWithContentDescription("Retour").performClick()
            waitTag("space")
            waitText("Compte Claude Code requis")
            waitText("1 compte IA", substring = true)
            compose.onNodeWithText("Journal des exécutions").assertDoesNotExist()
        }
}
