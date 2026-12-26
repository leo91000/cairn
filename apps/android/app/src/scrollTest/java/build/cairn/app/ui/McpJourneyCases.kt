package build.cairn.app.ui

import android.app.Application
import android.content.ContextWrapper
import android.content.Intent
import android.os.Bundle
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.core.net.toUri
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.BeginMcpOutput
import build.cairn.contracts.ListMcpsOutput
import build.cairn.contracts.McpConnectionStatus
import build.cairn.contracts.McpInput
import build.cairn.contracts.McpMutationOutput
import build.cairn.contracts.McpToolAnnotations
import build.cairn.contracts.McpTools
import build.cairn.contracts.ProbeMcpInput
import build.cairn.contracts.ProbeMcpOutput
import build.cairn.contracts.TestMcpAtRevisionInput
import build.cairn.contracts.UpdateMcpInput
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/** MCP journeys (list, connection page, add sheet), run under Robolectric and on a device. */
abstract class McpJourneyCases {
    @get:Rule val compose = createComposeRule()
    private lateinit var fixtureUi: FixtureUi
    private lateinit var captureBrowser: () -> McpBrowserTarget

    private val writer = "00000000-0000-4000-8000-0000000000a1"
    private val researcher = "00000000-0000-4000-8000-0000000000a2"

    private fun tool(name: String, annotations: McpToolAnnotations? = null) =
        McpTool(
            name = name,
            title = null,
            description = "Outil $name",
            inputSchema = null,
            annotations = annotations,
        )

    private val linear =
        Mcp(
            id = "00000000-0000-4000-8000-00000000b001",
            name = "Linear",
            url = "https://mcp.linear.app/mcp",
            auth = "oauth",
            signedIn = false,
            state = "untested",
            enabled = true,
            checkedAt = null,
            enabledTools = null,
            revision = 1,
        )
    private val docs =
        Mcp(
            signedIn = false,
            id = "00000000-0000-4000-8000-00000000b002",
            name = "Docs internes",
            url = "https://docs.example.com/mcp",
            auth = "bearer",
            hasToken = true,
            state = "error",
            error = "401 Unauthorized",
            enabled = true,
            checkedAt = System.currentTimeMillis() - 3 * 3_600_000,
            enabledTools = null,
            revision = 2,
        )
    private val notes =
        Mcp(
            signedIn = false,
            id = "00000000-0000-4000-8000-00000000b003",
            name = "Notes",
            transport = "stdio",
            command = "npx",
            args = listOf("-y", "notes-mcp"),
            state = "untested",
            enabled = true,
            checkedAt = null,
            enabledTools = null,
            revision = 3,
        )
    private val files =
        Mcp(
            signedIn = false,
            id = "00000000-0000-4000-8000-00000000b004",
            name = "Fichiers",
            url = "https://files.example.com/mcp",
            state = "connected",
            enabled = true,
            checkedAt = System.currentTimeMillis() - 60_000,
            enabledTools = null,
            revision = 4,
            tools =
                listOf(
                    tool("read_file", McpToolAnnotations(readOnlyHint = true)),
                    tool(
                        "write_file",
                        McpToolAnnotations(readOnlyHint = false, destructiveHint = false),
                    ),
                    tool("delete_file", McpToolAnnotations(readOnlyHint = false)),
                ),
        )
    private val archive =
        Mcp(
            signedIn = false,
            id = "00000000-0000-4000-8000-00000000b005",
            name = "Archives",
            url = "https://archive.example.com/mcp",
            state = "connected",
            enabled = false,
            checkedAt = null,
            enabledTools = null,
            revision = 5,
        )

    private fun agent(
        id: String,
        name: String,
        mcps: List<String>?,
        tools: Map<String, List<String>> = emptyMap(),
    ) =
        Agent(
            id = id,
            name = name,
            createdAt = 0,
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            revision = "r1",
            access =
                AccessPolicy(
                    mcpTools = McpTools(tools),
                    mcps = mcps,
                    projects = null,
                    skills = null,
                ),
        )

    private val agents =
        listOf(
            agent(MAIN_AGENT_ID, "Cairn", null),
            agent(
                writer,
                "Rédactrice",
                listOf("00000000-0000-4000-8000-00000000b004"),
                mapOf("00000000-0000-4000-8000-00000000b004" to listOf("read_file", "delete_file")),
            ),
            agent(researcher, "Chercheur", null),
        )

    /** The fixture's connections and every write the screens send, as "METHOD path body". */
    private class HeldMcpList(val failsAfterRelease: Boolean = false) {
        val started = java.util.concurrent.atomic.AtomicBoolean(false)
        val release = java.util.concurrent.CountDownLatch(1)
    }

    private fun unavailableMcpList() =
        MockResponse().setResponseCode(502).setBody("""{"error":"Liste indisponible."}""")

    private class McpLifecycleOwner : LifecycleOwner {
        override val lifecycle = LifecycleRegistry(this)
    }

    private class Fixture(initial: List<Mcp>) {
        @Volatile var focusedContent = false
        val mcps = CopyOnWriteArrayList(initial)
        val writes = CopyOnWriteArrayList<Pair<String, String>>()
        val probes = mutableMapOf<String, ProbeMcpOutput>()
        val requests = CopyOnWriteArrayList<String>()
        val browserUrls = CopyOnWriteArrayList<String>()
        val consentUrl = "https://provider.example/authorize"
        /** Starting a browser sign-in fails, after the connection was created. */
        @Volatile var failConnect = false
        var holdConnect: java.util.concurrent.CountDownLatch? = null
        @Volatile var holdCallback = false
        @Volatile var failReplyAfterCreate = false
        @Volatile var secondInstallationAvailable = false
        @Volatile var rejectPathOverride = false
        @Volatile var loseFirstRejectedCreate = false
        var holdTest: java.util.concurrent.CountDownLatch? = null
        var revisionTestConflict = false
        val createdByRequest = java.util.concurrent.ConcurrentHashMap<String, Mcp>()
        /** After a creation, listing connections fails until a test clears it. */
        @Volatile var failListAfterCreate = false
        @Volatile var failListAfterUpdate = false
        @Volatile var failListAfterDelete = false
        var holdDelete: java.util.concurrent.CountDownLatch? = null
        var agentsAfterDelete: List<Agent>? = null
        @Volatile var updatedAgents: List<Agent>? = null
        @Volatile var failList = false
        /** A list the server keeps answering, as a late refresh would. */
        @Volatile var frozenList: List<Mcp>? = null
        val holdNextList = java.util.concurrent.atomic.AtomicReference<HeldMcpList?>()
        var holdListAfterCallback: HeldMcpList? = null
        var lifecycleOwner: LifecycleOwner? = null
        /** Probes that wait for their latch before answering, by URL. */
        val heldProbes =
            java.util.concurrent.ConcurrentHashMap<String, java.util.concurrent.CountDownLatch>()
        val heldCreates =
            java.util.concurrent.ConcurrentHashMap<String, java.util.concurrent.CountDownLatch>()
        var holdCreatedResponse: java.util.concurrent.CountDownLatch? = null
        val heldUpdates =
            java.util.concurrent.ConcurrentHashMap<String, java.util.concurrent.CountDownLatch>()
        /** Names whose next creation fails once. */
        val failCreate: MutableSet<String> = java.util.concurrent.ConcurrentHashMap.newKeySet()

        fun holdNextListAfterCallback() {
            val held = holdListAfterCallback ?: return
            frozenList = null
            holdNextList.compareAndSet(null, held)
        }

        fun bodies(path: String) =
            writes
                .filter { it.first == path }
                .map { wireJson.parseToJsonElement(it.second).jsonObject }
    }

    private fun dispatcher(fixture: Fixture) =
        object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse =
                try {
                    fixture.requests += "${request.method} ${request.path}"
                    answer(request)
                } catch (e: Throwable) {
                    fixture.requests += "FAILED ${request.path}: $e"
                    throw e
                }

            fun answer(request: RecordedRequest): MockResponse {
                val path =
                    request.path
                        .orEmpty()
                        .replace(
                            "/api/installations/second/api/",
                            "/api/installations/fixture/api/",
                        )
                val body = request.body.readUtf8()
                if (request.method != "GET") {
                    if (request.getHeader("X-CSRF-Token") != "fixture-csrf")
                        return MockResponse().setResponseCode(403)
                    fixture.writes +=
                        "${request.method} ${path.substringAfter("/api/installations/fixture/api")}" to
                            body.ifBlank { "{}" }
                }
                val mcpPath = path.substringAfter("/api/installations/fixture/api/mcps", "")
                val result =
                    when {
                        path == "/api/installations" ->
                            if (fixture.secondInstallationAvailable)
                                beaconInstallationsFixture().dropLast(1) +
                                    """,{"id":"second","name":"Autre installation","role":"owner","online":true}]"""
                            else beaconInstallationsFixture()
                        path == "/api/account/session" -> beaconAccountFixture("fixture-csrf")
                        path == "/api/installations/fixture/api/agents" ->
                            wireJson.encodeToString(
                                build.cairn.contracts.ListAgentsOutput(
                                    fixture.updatedAgents ?: agents
                                )
                            )
                        path == "/api/installations/fixture/api/mcps" &&
                            request.method == "GET" &&
                            fixture.failList -> return unavailableMcpList()
                        path == "/api/installations/fixture/api/mcps" &&
                            request.method == "GET" -> {
                            val snapshot = fixture.frozenList ?: fixture.mcps.toList()
                            fixture.holdNextList.getAndSet(null)?.let { held ->
                                held.started.set(true)
                                held.release.await(30, java.util.concurrent.TimeUnit.SECONDS)
                                if (held.failsAfterRelease) return unavailableMcpList()
                            }
                            wireJson.encodeToString(ListMcpsOutput(snapshot))
                        }
                        path == "/api/installations/fixture/api/mcps" -> {
                            val input = wireJson.decodeFromString(McpInput.serializer(), body)
                            if (
                                fixture.rejectPathOverride && input.env?.containsKey("PATH") == true
                            ) {
                                if (fixture.loseFirstRejectedCreate) {
                                    fixture.loseFirstRejectedCreate = false
                                    return MockResponse()
                                        .setResponseCode(502)
                                        .setBody("""{"error":"Réponse de création perdue."}""")
                                }
                                return MockResponse()
                                    .setResponseCode(400)
                                    .setBody("""{"error":"PATH ne peut pas être remplacé."}""")
                            }
                            val previous = input.creationId?.let(fixture.createdByRequest::get)
                            if (previous != null)
                                return MockResponse()
                                    .setBody(
                                        wireJson.encodeToString(
                                            previous.copy(replayedCreation = true)
                                        )
                                    )
                            fixture.heldCreates[input.url]?.await(
                                30,
                                java.util.concurrent.TimeUnit.SECONDS,
                            )
                            if (fixture.failCreate.remove(input.name))
                                return MockResponse()
                                    .setResponseCode(502)
                                    .setBody("""{"error":"Le serveur ne répond pas."}""")
                            val created =
                                Mcp(
                                    id =
                                        "00000000-0000-4000-8000-0000000c%04d"
                                            .format(fixture.mcps.size),
                                    name = input.name,
                                    transport = input.transport,
                                    url = input.url,
                                    command = input.command,
                                    args = input.args,
                                    auth = input.auth,
                                    envKeys = input.env?.keys?.toList().orEmpty(),
                                    allowPrivateNetwork = input.allowPrivateNetwork,
                                    hasToken = input.token != null,
                                    signedIn = false,
                                    enabled = true,
                                    checkedAt = null,
                                    enabledTools = null,
                                    revision = 1,
                                )
                            fixture.mcps += created
                            input.creationId?.let { fixture.createdByRequest[it] = created }
                            fixture.holdCreatedResponse?.await(
                                30,
                                java.util.concurrent.TimeUnit.SECONDS,
                            )
                            if (fixture.failListAfterCreate) fixture.failList = true
                            if (fixture.failReplyAfterCreate) {
                                fixture.failReplyAfterCreate = false
                                return MockResponse()
                                    .setResponseCode(502)
                                    .setBody("""{"error":"Réponse de création perdue."}""")
                            }
                            wireJson.encodeToString(created)
                        }
                        mcpPath == "/probe" -> {
                            val input = wireJson.decodeFromString(ProbeMcpInput.serializer(), body)
                            fixture.heldProbes[input.url]?.await(
                                30,
                                java.util.concurrent.TimeUnit.SECONDS,
                            )
                            wireJson.encodeToString(
                                fixture.probes[input.url]
                                    ?: ProbeMcpOutput(
                                        auth = "none",
                                        error = "Aucune réponse",
                                        name = "",
                                        privateNetwork = false,
                                        reachable = false,
                                        toolCount = null,
                                    )
                            )
                        }
                        mcpPath.isNotEmpty() -> {
                            val id = mcpPath.removePrefix("/").substringBefore('/')
                            val action = mcpPath.removePrefix("/$id").removePrefix("/")
                            val index = fixture.mcps.indexOfFirst { it.id == id }
                            if (index < 0) {
                                if (action == "callback") fixture.holdNextListAfterCallback()
                                return MockResponse().setResponseCode(404)
                            }
                            val current = fixture.mcps[index]
                            when {
                                action == "test-at-revision" && fixture.revisionTestConflict ->
                                    return MockResponse()
                                        .setResponseCode(409)
                                        .setBody("""{"error":"Ce MCP a changé avant le test."}""")
                                action == "test-at-revision" -> {
                                    val input =
                                        wireJson.decodeFromString(
                                            TestMcpAtRevisionInput.serializer(),
                                            body,
                                        )
                                    if (input.revision != current.revision)
                                        return MockResponse().setResponseCode(409)
                                    fixture.holdTest?.await(
                                        30,
                                        java.util.concurrent.TimeUnit.SECONDS,
                                    )
                                    val tested =
                                        current.copy(
                                            state = "connected",
                                            checkedAt = System.currentTimeMillis(),
                                            tools = listOf(tool("ping")),
                                        )
                                    fixture.mcps[index] = tested
                                    wireJson.encodeToString(tested)
                                }
                                action == "connect" && fixture.failConnect ->
                                    return MockResponse()
                                        .setResponseCode(502)
                                        .setBody("""{"error":"Fournisseur OAuth injoignable."}""")
                                action == "connect" -> {
                                    fixture.holdConnect?.await(
                                        30,
                                        java.util.concurrent.TimeUnit.SECONDS,
                                    )
                                    wireJson.encodeToString(BeginMcpOutput(fixture.consentUrl))
                                }
                                action == "callback" && fixture.holdCallback ->
                                    wireJson.encodeToString(McpConnectionStatus(true, null))
                                action == "callback" -> {
                                    fixture.mcps[index] =
                                        current.copy(
                                            state = "connected",
                                            signedIn = true,
                                        )
                                    fixture.holdNextListAfterCallback()
                                    wireJson.encodeToString(McpConnectionStatus(false, "connected"))
                                }
                                action == "disconnect" -> {
                                    // Removing credentials makes a new revision, as on the server.
                                    fixture.mcps[index] =
                                        current.copy(
                                            envKeys = emptyList(),
                                            hasToken = false,
                                            hasClientSecret = false,
                                            signedIn = false,
                                            state = "untested",
                                            revision = current.revision + 1,
                                        )
                                    wireJson.encodeToString(
                                        McpMutationOutput(true, revision = current.revision + 1)
                                    )
                                }
                                action == "cancel" ->
                                    wireJson.encodeToString(McpMutationOutput(true))
                                request.method == "DELETE" -> {
                                    fixture.holdDelete?.await(
                                        30,
                                        java.util.concurrent.TimeUnit.SECONDS,
                                    )
                                    fixture.mcps.removeAt(index)
                                    fixture.updatedAgents = fixture.agentsAfterDelete
                                    if (fixture.failListAfterDelete) fixture.failList = true
                                    wireJson.encodeToString(McpMutationOutput(true))
                                }
                                request.method == "PUT" -> {
                                    val update =
                                        wireJson.decodeFromString(UpdateMcpInput.serializer(), body)
                                    fixture.heldUpdates[id]?.await(
                                        30,
                                        java.util.concurrent.TimeUnit.SECONDS,
                                    )
                                    if (update.revision != current.revision)
                                        return MockResponse()
                                            .setResponseCode(409)
                                            .setBody(
                                                """{"error":"Ce MCP a changé entre-temps. Rechargez-le."}"""
                                            )
                                    val endpointChanged =
                                        update.connection.transport != current.transport ||
                                            update.connection.url != current.url ||
                                            update.connection.auth != current.auth ||
                                            update.connection.clientId != current.clientId ||
                                            update.connection.scopes != current.scopes
                                    val saved =
                                        current.copy(
                                            name = update.connection.name,
                                            transport = update.connection.transport,
                                            url = update.connection.url,
                                            auth = update.connection.auth,
                                            clientId = update.connection.clientId,
                                            scopes = update.connection.scopes,
                                            args = update.connection.args,
                                            enabled = update.connection.enabled,
                                            enabledTools = update.connection.enabledTools,
                                            signedIn =
                                                if (endpointChanged) false else current.signedIn,
                                            // Saving resets the state, as the server does.
                                            state = "untested",
                                            revision = current.revision + 1,
                                        )
                                    fixture.mcps[index] = saved
                                    if (fixture.failListAfterUpdate) fixture.failList = true
                                    wireJson.encodeToString(saved)
                                }
                                else -> "{}"
                            }
                        }
                        path == "/api/installations/fixture/api/overview" -> "{}"
                        path == "/api/installations/fixture/api/codex/models" ->
                            """{"connected":true,"models":[]}"""
                        else -> {
                            val encoded = request.requestUrl?.encodedPath.orEmpty()
                            when {
                                encoded.endsWith("/api/projects") -> """{"projects":[]}"""
                                encoded.endsWith("/api/agents") -> """{"agents":[]}"""
                                else -> "[]"
                            }
                        }
                    }
                return MockResponse().setBody(result)
            }
        }

    /**
     * Hosts the list and the connection page as the app's navigation does; [opened] logs routes.
     */
    @Composable
    private fun McpHost(
        vm: CairnViewModel,
        state: Workspace,
        start: String,
        opened: MutableList<String>,
    ) {
        var route by rememberSaveable { mutableStateOf(start) }
        val destination = route
        val host = rememberInMemory("mcp-browser-host") { McpBrowserHost() }.value
        val context = LocalContext.current
        SideEffect {
            captureBrowser = { host.capture(destination) }
            host.show(destination, context)
        }
        DisposableEffect(host, context) {
            onDispose { host.detach(context) }
        }
        val go: (String) -> Unit = {
            opened += it
            if (it.startsWith("mcps")) route = it
        }
        CompositionLocalProvider(LocalMcpBrowserTarget provides { host.capture(destination) }) {
            if (route == "mcps")
                ConnectionsScreen(vm, state, start = ConnectionKind.Mcp, navigate = go)
            else {
                val uri = "cairn://app/$route".toUri()
                McpScreen(
                    vm,
                    state,
                    uri.pathSegments[1],
                    initialSection = uri.getQueryParameter("section").orEmpty(),
                    signingIn = uri.getQueryParameter("oauth").orEmpty().isNotEmpty(),
                    back = { route = "mcps" },
                    navigate = go,
                )
            }
        }
    }

    private fun journey(
        start: String,
        mcps: List<Mcp> = listOf(linear, docs, notes, files, archive),
        prepare: Fixture.() -> Unit = {},
        body: (Fixture, MutableList<String>) -> Unit,
    ) {
        MockWebServer().use { server ->
            FixtureUi(compose).use { ui ->
                fixtureUi = ui
                val fixture = Fixture(mcps).apply(prepare)
                server.dispatcher = dispatcher(fixture)
                val origin = server.startLoopback().toString()
                val vm =
                    CairnViewModel(
                        ApplicationProvider.getApplicationContext<Application>(),
                        McpVault(),
                        beaconOrigin = "",
                    )
                model = vm
                val opened = CopyOnWriteArrayList<String>()
                val connected = java.util.concurrent.atomic.AtomicBoolean(false)
                val owner = RetainedOwner()
                retainedOwner = owner
                restoration = StateRestorationTester(compose)
                fixtureUi.setContent(vm, restoration) {
                    val state by vm.state.collectAsStateWithLifecycle()
                    val context = LocalContext.current
                    val localBrowser =
                        remember(context) {
                            object : ContextWrapper(context) {
                                override fun startActivity(intent: Intent, options: Bundle?) {
                                    // Capture this journey's Custom Tab without pausing its
                                    // activity.
                                    if (
                                        intent.action == Intent.ACTION_VIEW &&
                                            intent.dataString == fixture.consentUrl &&
                                            intent.hasExtra(CustomTabsIntent.EXTRA_SESSION)
                                    ) {
                                        fixture.browserUrls += fixture.consentUrl
                                    } else {
                                        super.startActivity(intent, options)
                                    }
                                }
                            }
                        }
                    var loaded by remember { mutableStateOf(false) }
                    if (state.agents.isNotEmpty()) loaded = true
                    LaunchedEffect(Unit) {
                        if (connected.getAndSet(true)) return@LaunchedEffect
                        vm.state.first { it.ready }
                        vm.connect(origin)
                    }
                    // Like a navigation entry: kept across configuration changes.
                    CompositionLocalProvider(
                        LocalLifecycleOwner provides
                            (fixture.lifecycleOwner ?: LocalLifecycleOwner.current),
                        androidx.lifecycle.viewmodel.compose.LocalViewModelStoreOwner provides
                            owner,
                        LocalFocusMode provides { fixture.focusedContent = it },
                        LocalContext provides localBrowser,
                    ) {
                        CairnTheme {
                            Surface(Modifier.fillMaxSize()) {
                                Box(Modifier.systemBarsPadding()) {
                                    if (loaded) McpHost(vm, state, start, opened)
                                }
                            }
                        }
                    }
                }

                // connect() publishes the rows before it clears busy and enables their actions.
                waitForModel { vm.state.value.run { agents.isNotEmpty() && !busy } }
                body(fixture, opened)
            }
        }
    }

    private fun waitForText(text: String, substring: Boolean = false) =
        compose.waitUntil(15000) {
            compose.onAllNodesWithText(text, substring).fetchSemanticsNodes().isNotEmpty()
        }

    private fun waitForTag(tag: String) =
        compose.waitUntil(15000) {
            compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
        }

    // HTTP responses may post ViewModel work to the Android main looper between Compose frames.
    private fun waitForModel(condition: () -> Boolean) =
        compose.waitUntil(15000) { compose.runOnIdle(condition) }

    private fun waitForUndeliveredSignIn(held: HeldMcpList) = waitForModel {
        held.started.get() && model.mcpSignIn.value?.outcome?.result == McpSignIn.Result.CONNECTED
    }

    private lateinit var model: CairnViewModel
    private lateinit var restoration: StateRestorationTester
    private lateinit var retainedOwner: RetainedOwner

    private class RetainedOwner : androidx.lifecycle.ViewModelStoreOwner {
        override val viewModelStore = androidx.lifecycle.ViewModelStore()
    }

    /** A configuration change: saved state is restored and memory is kept. */
    private fun rotate() {
        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
    }

    /** The process is killed in the background: only saved state comes back. */
    private fun restartProcess() {
        compose.runOnUiThread {
            androidx.lifecycle
                .ViewModelProvider(retainedOwner)[McpRetained::class.java]
                .states
                .clear()
        }
        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
    }

    private fun waitForWrite(fixture: Fixture, write: String) =
        try {
            compose.waitUntil(15000) {
                // Reading the tree lets the main looper resume the screens' requests.
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.writes.any { it.first == write }
            }
        } catch (e: Throwable) {
            compose.onAllNodes(isRoot()).printToLog("MCPDEBUG")
            throw AssertionError(
                "No $write in ${fixture.writes.map { it.first }}; requests=${fixture.requests}; error=${model.state.value.error} busy=${model.state.value.busy}",
                e,
            )
        }

    private fun waitForLostCreateReply(fixture: Fixture) {
        waitForWrite(fixture, "POST /mcps")
        // A background list failure can replace the creation error before it is rendered.
        waitForModel { !fixture.failReplyAfterCreate && !model.state.value.busy }
    }

    // The keyboard can move a modal sheet between Compose finding a node and injecting a tap.
    private fun SemanticsNodeInteraction.performEnabledClick() =
        assertIsDisplayed().assertIsEnabled().performSemanticsAction(SemanticsActions.OnClick)

    private fun click(text: String) =
        compose.onNodeWithText(text).performScrollTo().performEnabledClick()

    private fun explain(about: String) =
        compose
            .onNodeWithContentDescription(helpLabel(about))
            .performScrollTo()
            .performEnabledClick()

    private fun openSecondInstallation() {
        kotlinx.coroutines.runBlocking {
            assertTrue(
                model.openNotification(model.state.value.origin + "second", "fixture-account")
            )
        }
        assertEquals("second", model.state.value.installation?.id)
    }

    @Test
    fun theListPutsConnectionsThatNeedSomeoneFirstWithTheirFix() =
        journey("mcps") { fixture, opened ->
            waitForTag("mcps-Attention")
            val section =
                SemanticsMatcher("an MCP list section") {
                    it.config.getOrNull(SemanticsProperties.TestTag)?.startsWith("mcps-") == true
                }
            assertEquals(
                listOf("mcps-Attention", "mcps-Connected", "mcps-Off"),
                compose.onAllNodes(section).fetchSemanticsNodes().map {
                    it.config[SemanticsProperties.TestTag]
                },
            )
            assertEquals(
                listOf(
                    "mcp-00000000-0000-4000-8000-00000000b001",
                    "mcp-00000000-0000-4000-8000-00000000b002",
                    "mcp-00000000-0000-4000-8000-00000000b003",
                ),
                compose
                    .onAllNodes(hasAnyAncestor(hasTestTag("mcps-Attention")) and hasClickAction())
                    .fetchSemanticsNodes()
                    .mapNotNull { it.config.getOrNull(SemanticsProperties.TestTag) },
            )

            compose
                .onNodeWithText(
                    "Connectez-vous à Linear pour que les agents découvrent et appellent ses outils."
                )
                .assertExists()
            compose.onNodeWithText("401 Unauthorized · il y a 3 h").assertExists()
            compose.onNodeWithText("Testez la connexion pour découvrir ses outils.").assertExists()
            // A plain error is retried, not fixed by replacing the token.
            compose.onNodeWithText("Remplacer le jeton").assertDoesNotExist()
            // The main agent, the agent granted every connection and the one granted Fichiers.
            compose.onNodeWithText("3/3 outils · 3 agents").assertExists()
            compose.onNodeWithText("Masqué aux agents", substring = true).assertExists()

            // The disabled server stays apart from those that serve agents.
            compose
                .onNode(
                    hasTestTag("mcp-00000000-0000-4000-8000-00000000b005") and
                        hasAnyAncestor(hasTestTag("mcps-Off"))
                )
                .assertExists()

            compose
                .onNode(
                    hasText("Tester") and
                        hasAnyAncestor(hasTestTag("mcp-00000000-0000-4000-8000-00000000b003"))
                )
                .performClick()
            waitForWrite(
                fixture,
                "POST /mcps/00000000-0000-4000-8000-00000000b003/test-at-revision",
            )
            // Tested, it joins the ready connections.
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(
                        hasTestTag("mcp-00000000-0000-4000-8000-00000000b003") and
                            hasAnyAncestor(hasTestTag("mcps-Connected"))
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }

            compose.onNodeWithTag("mcp-00000000-0000-4000-8000-00000000b002").performClick()
            assertEquals("mcps/00000000-0000-4000-8000-00000000b002?section=&oauth=", opened.last())
            waitForTag("mcp-page")
            compose.onNodeWithText("401 Unauthorized").assertExists()
        }

    @Test
    fun aPendingSignInSurvivesOpeningTheConnectionAndGoingBack() =
        journey("mcps", mcps = listOf(linear), prepare = { holdCallback = true }) { fixture, opened
            ->
            waitForTag("mcp-${linear.id}")
            compose.onNodeWithText("Se connecter").performClick()
            waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
            compose.onNodeWithTag("mcp-${linear.id}").performClick()
            waitForTag("mcp-page")
            assertEquals(mcpRoute(linear.id, signingIn = true), opened.last())
            val other = "00000000-0000-4000-8000-00000000b009"
            compose.runOnUiThread {
                val browser = captureBrowser()
                model.perform { beginSignIn(browser, other, revision = 0) }
            }
            compose.waitUntil(15000) {
                model.state.value.error == "Terminez la connexion OAuth en cours."
            }
            assertTrue(fixture.bodies("POST /mcps/$other/connect").isEmpty())
            compose.onNodeWithContentDescription("Retour").performClick()
            waitForTag("mcp-${linear.id}")
            fixture.holdCallback = false
            waitForText("MCP connecté.")
        }

    @Test
    fun aLateSignInDoesNotOpenTheBrowserAfterLeavingAndReturning() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(linear), prepare = { holdConnect = release }) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/connect")
                compose.onNodeWithTag("mcp-${linear.id}").performClick()
                waitForTag("mcp-page")
                compose.onNodeWithContentDescription("Retour").performClick()
                waitForTag("mcp-${linear.id}")
            } finally {
                release.countDown()
            }
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            assertTrue(fixture.browserUrls.isEmpty())
            assertTrue(fixture.bodies("POST /mcps/${linear.id}/callback").isEmpty())
        }
    }

    @Test
    fun aLateSignInOpensTheBrowserAfterRotationOnTheSamePage() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(linear), prepare = { holdConnect = release }) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/connect")
                rotate()
                waitForTag("mcp-${linear.id}")
            } finally {
                release.countDown()
            }
            waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
            assertEquals(listOf(fixture.consentUrl), fixture.browserUrls)
        }
    }

    @Test
    fun aLateSignInCannotOpenTheProviderForAnOlderSettingsRevision() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(linear), prepare = { holdConnect = release }) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/connect")
                fixture.mcps[0] = linear.copy(auth = "none", revision = linear.revision + 1)
                compose.runOnUiThread { model.viewModelScope.launch { model.refreshMcps() } }
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    model.state.value.mcps.singleOrNull()?.auth == "none"
                }
                fixture.frozenList = listOf(linear)
                compose.runOnUiThread { model.viewModelScope.launch { model.refreshMcps() } }
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    model.state.value.mcps.singleOrNull()?.revision == linear.revision
                }
            } finally {
                release.countDown()
            }
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            assertTrue(fixture.browserUrls.isEmpty())
            assertTrue(fixture.bodies("POST /mcps/${linear.id}/callback").isEmpty())
        }
    }

    @Test
    fun aListReadStartedBeforeTestingCannotRestoreTheUntestedResult() =
        journey(
            "mcps",
            mcps = listOf(notes),
            // The workspace supplies the initial row. Keep the screen poll below STARTED so
            // only the explicit refresh can claim the held response.
            prepare = { lifecycleOwner = McpLifecycleOwner() },
        ) { fixture, _ ->
            val held = HeldMcpList()
            val applied = java.util.concurrent.atomic.AtomicReference<Boolean?>()
            try {
                waitForTag("mcp-${notes.id}")
                compose.runOnUiThread {
                    fixture.holdNextList.set(held)
                    model.viewModelScope.launch { applied.set(model.refreshMcps()) }
                }
                compose.waitUntil(15000) { held.started.get() }
                compose.onNodeWithText("Tester").performClick()
                waitForTag("mcps-Connected")
                assertNull(applied.get())
                held.release.countDown()
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    applied.get() != null
                }
                assertEquals(false, applied.get())
                val item = model.state.value.mcps.single()
                assertEquals(notes.revision, item.revision)
                assertEquals("connected", item.state)
                assertEquals(listOf("ping"), item.tools.map { it.name })
                compose.onNodeWithTag("mcps-Connected").assertExists()
            } finally {
                held.release.countDown()
            }
        }

    @Test
    fun aLateTestResultCannotRestoreADeletedConnection() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(notes), prepare = { holdTest = release }) { fixture, _ ->
            try {
                waitForTag("mcp-${notes.id}")
                compose.onNodeWithText("Tester").performClick()
                waitForWrite(fixture, "POST /mcps/${notes.id}/test-at-revision")
                fixture.frozenList = emptyList()
                compose.runOnUiThread { model.viewModelScope.launch { model.refreshMcps() } }
                waitForText("Connectez vos outils")
                fixture.failList = true
            } finally {
                release.countDown()
            }
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            compose.onNodeWithTag("mcp-${notes.id}").assertDoesNotExist()
            assertTrue(model.state.value.mcps.isEmpty())
        }
    }

    @Test
    fun aLateCreateCannotRestoreAConnectionAlreadySeenAndDeleted() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(files), prepare = { holdCreatedResponse = release }) {
            fixture,
            opened ->
            try {
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose.onNodeWithTag("mcp-paste").performTextInput("printf delayed-create")
                compose.onNodeWithText("Ajouter et tester").performEnabledClick()
                waitForWrite(fixture, "POST /mcps")
                compose.waitUntil(15000) { fixture.mcps.size == 2 }
                val created = fixture.mcps.last()
                compose.runOnUiThread { model.viewModelScope.launch { model.refreshMcps() } }
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    model.state.value.mcps.any { it.id == created.id }
                }
                fixture.mcps.remove(created)
                compose.runOnUiThread { model.viewModelScope.launch { model.refreshMcps() } }
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    model.state.value.mcps.none { it.id == created.id }
                }
                fixture.failList = true
            } finally {
                release.countDown()
            }
            waitForText("Ce MCP a été supprimé après son ajout.")
            assertEquals(listOf(files.id), model.state.value.mcps.map { it.id })
            assertTrue(opened.isEmpty())
        }
    }

    @Test
    fun aBatchDisplaysGuardedTestResultsWhenTheListRefreshFails() =
        journey("mcps", mcps = listOf(files), prepare = { failListAfterCreate = true }) { _, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"first":{"command":"printf","args":["first"]},"second":{"command":"printf","args":["second"]}}}"""
                )
            compose.onNodeWithText("Ajouter 2 MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            val tested = model.state.value.mcps.filter { it.name in setOf("First", "Second") }
            assertEquals(2, tested.size)
            assertTrue(
                tested.all {
                    it.state == "connected" && it.tools.map { tool -> tool.name } == listOf("ping")
                }
            )
        }

    @Test
    fun aDeletedConnectionDoesNotLeaveTheListWaitingForSignIn() {
        val held = HeldMcpList()
        val owner = McpLifecycleOwner()
        compose.runOnIdle { owner.lifecycle.currentState = Lifecycle.State.RESUMED }
        journey(
            "mcps",
            mcps = listOf(linear, notes),
            prepare = {
                holdCallback = true
                holdListAfterCallback = held
                lifecycleOwner = owner
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
                fixture.mcps.remove(linear)
                compose.waitUntil(15000) { held.started.get() }
                compose.onNodeWithText("Tester").assertIsEnabled()
                compose
                    .onNodeWithText("Cette connexion n’est plus disponible.")
                    .assertDoesNotExist()

                compose.runOnIdle { owner.lifecycle.currentState = Lifecycle.State.CREATED }
                held.release.countDown()
                compose.runOnIdle { owner.lifecycle.currentState = Lifecycle.State.RESUMED }
                waitForText("Cette connexion n’est plus disponible.")
                compose.onNodeWithTag("mcp-${linear.id}").assertDoesNotExist()
                compose.onNodeWithText("Tester").performClick()
                waitForWrite(fixture, "POST /mcps/${notes.id}/test-at-revision")
            } finally {
                held.release.countDown()
            }
        }
    }

    @Test
    fun aMissingSignInSettlesEvenWhenTheListReadFails() =
        journey("mcps", mcps = listOf(linear, notes), prepare = { holdCallback = true }) {
            fixture,
            _ ->
            waitForTag("mcp-${linear.id}")
            compose.onNodeWithText("Se connecter").performClick()
            waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
            fixture.failList = true
            fixture.mcps.remove(linear)
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                model.mcpSignIn.value?.id == null &&
                    model.state.value.error == "Liste indisponible."
            }
            compose.onNodeWithTag("mcp-${linear.id}").assertExists()
            compose.onNodeWithText("Cette connexion n’est plus disponible.").assertDoesNotExist()
            compose.onNodeWithText("Tester").assertIsEnabled()

            fixture.failList = false
            waitForText("Cette connexion n’est plus disponible.")
            compose.onNodeWithTag("mcp-${linear.id}").assertDoesNotExist()
        }

    @Test
    fun aDiscardedListReadDoesNotPublishTheMissingSignInOutcome() {
        val discarded = HeldMcpList()
        val current = HeldMcpList()
        journey(
            "mcps",
            mcps = listOf(linear),
            prepare = {
                holdCallback = true
                frozenList = listOf(linear)
                holdListAfterCallback = discarded
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
                fixture.mcps.remove(linear)
                compose.waitUntil(15000) { discarded.started.get() }

                compose.runOnIdle {
                    model.fenceMcpRefresh()
                    fixture.holdNextList.set(current)
                }
                discarded.release.countDown()
                compose.waitUntil(15000) { current.started.get() }
                compose.onNodeWithTag("mcp-${linear.id}").assertExists()
                compose
                    .onNodeWithText("Cette connexion n’est plus disponible.")
                    .assertDoesNotExist()

                current.release.countDown()
                waitForText("Cette connexion n’est plus disponible.")
                compose.onNodeWithTag("mcp-${linear.id}").assertDoesNotExist()
            } finally {
                discarded.release.countDown()
                current.release.countDown()
            }
        }
    }

    @Test
    fun aDeletedConnectionPageShowsTheSignInOutcome() =
        journey("mcps", mcps = listOf(linear), prepare = { holdCallback = true }) { fixture, _ ->
            waitForTag("mcp-${linear.id}")
            compose.onNodeWithText("Se connecter").performClick()
            waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
            compose.onNodeWithTag("mcp-${linear.id}").performClick()
            waitForTag("mcp-page")

            fixture.mcps.remove(linear)
            waitForText("Ce MCP n’existe plus")
            waitForText("Cette connexion n’est plus disponible.")
            compose.onNodeWithTag("mcp-page").assertDoesNotExist()
        }

    @Test
    fun anotherConnectionPageKeepsTheMissingSignInWarningOffTheList() {
        val held = HeldMcpList()
        journey(
            "mcps",
            mcps = listOf(linear, notes),
            prepare = {
                holdCallback = true
                frozenList = listOf(linear, notes)
                holdListAfterCallback = held
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
                compose.onNodeWithTag("mcp-${notes.id}").performClick()
                waitForTag("mcp-page")

                fixture.mcps.remove(linear)
                compose.waitUntil(15000) { held.started.get() }
                val warning = "L’autorisation OAuth de l’autre MCP n’est plus disponible."
                waitForText(warning)

                fixture.failList = true
                compose.onNodeWithContentDescription("Retour").performClick()
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText(warning).assertDoesNotExist()
                assertNull(model.state.value.notice)
            } finally {
                held.release.countDown()
            }
        }
    }

    @Test
    fun deletingTheConnectionClearsItsUndeliveredSignInOutcome() {
        val held = HeldMcpList()
        journey(
            mcpRoute(linear.id, signingIn = true),
            mcps = listOf(linear),
            prepare = { holdListAfterCallback = held },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-page")
                waitForUndeliveredSignIn(held)
                compose.onNodeWithContentDescription("Plus d’actions").performClick()
                compose.onNodeWithText("Supprimer le MCP").performClick()
                waitForText("Supprimer ${linear.name} ?")
                compose.onNodeWithText("Confirmer").performClick()
                waitForWrite(fixture, "DELETE /mcps/${linear.id}")
                waitForTag("connections")

                assertNull(model.mcpSignIn.value?.outcome)
                assertEquals("MCP supprimé", model.state.value.notice)
                held.release.countDown()
                compose.onNodeWithText("MCP connecté.").assertDoesNotExist()
            } finally {
                held.release.countDown()
            }
        }
    }

    @Test
    fun aCompletedSignInIsNotShownAfterAnotherClientDeletesTheConnection() {
        val held = HeldMcpList(failsAfterRelease = true)
        journey(
            mcpRoute(linear.id, signingIn = true),
            mcps = listOf(linear),
            prepare = { holdListAfterCallback = held },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-page")
                compose.waitUntil(15000) { held.started.get() }
                fixture.mcps.removeIf { it.id == linear.id }
                compose.runOnIdle { model.viewModelScope.launch { model.refreshMcps() } }
                waitForText("Ce MCP n’existe plus")

                held.release.countDown()
                waitForModel { model.state.value.error == "Liste indisponible." }
                compose.onNodeWithText("MCP connecté.").assertDoesNotExist()
            } finally {
                held.release.countDown()
            }
        }
    }

    @Test
    fun theMissingDetailDoesNotShowAnEarlierSignInSuccess() =
        journey(mcpRoute(linear.id, signingIn = true), mcps = listOf(linear)) { fixture, _ ->
            waitForText("MCP connecté.")
            fixture.mcps.removeIf { it.id == linear.id }

            waitForText("Ce MCP n’existe plus")
            compose.onNodeWithText("MCP connecté.").assertDoesNotExist()
        }

    @Test
    fun removingCredentialsClearsTheUndeliveredSignInOutcome() {
        val held = HeldMcpList()
        journey(
            mcpRoute(linear.id, signingIn = true),
            mcps = listOf(linear),
            prepare = { holdListAfterCallback = held },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-page")
                waitForUndeliveredSignIn(held)
                compose.onNodeWithContentDescription("Plus d’actions").performClick()
                compose.onNodeWithText("Retirer les identifiants").performClick()
                compose.onNodeWithText("Confirmer").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/disconnect")
                waitForModel { model.state.value.notice == "Identifiants retirés" }

                assertNull(model.mcpSignIn.value?.outcome)
                held.release.countDown()
                compose.onNodeWithText("MCP connecté.").assertDoesNotExist()
            } finally {
                held.release.countDown()
            }
        }
    }

    @Test
    fun anotherConnectionPageReconcilesACompletedSignInBeforePostingTheNotice() {
        val held = HeldMcpList()
        journey(
            "mcps",
            mcps = listOf(linear, notes),
            prepare = {
                holdCallback = true
                holdListAfterCallback = held
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${linear.id}")
                compose.onNodeWithText("Se connecter").performClick()
                waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
                compose.onNodeWithTag("mcp-${notes.id}").performClick()
                waitForTag("mcp-page")

                fixture.holdCallback = false
                waitForUndeliveredSignIn(held)
                assertNull(model.state.value.notice)

                val revision = linear.revision + 1
                fixture.mcps.replaceAll { mcp ->
                    if (mcp.id == linear.id)
                        mcp.copy(signedIn = false, state = "untested", revision = revision)
                    else mcp
                }
                compose.runOnIdle { model.fenceMcpRefresh() }
                held.release.countDown()
                waitForModel {
                    model.state.value.mcps.any { it.id == linear.id && it.revision == revision } &&
                        model.mcpSignIn.value?.outcome == null
                }
                assertNull(model.state.value.notice)
            } finally {
                held.release.countDown()
            }
        }
    }

    @Test
    fun aSuccessfulInFlightCreateOpensTheConnectionAfterRotation() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(files), prepare = { heldCreates[""] = release }) {
            fixture,
            opened ->
            try {
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose.onNodeWithTag("mcp-paste").performTextInput("printf rotation-fixture")
                compose.onNodeWithText("Ajouter et tester").performEnabledClick()
                waitForWrite(fixture, "POST /mcps")
                rotate()
                release.countDown()
                waitForTag("mcp-page")
                val added = fixture.mcps.single { it.id != files.id }
                assertEquals(listOf(mcpRoute(added.id)), opened)
                assertEquals(1, fixture.bodies("POST /mcps").size)
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun aConfidentialCreationWithALostResponseRequiresCheckingTheListAfterRestart() {
        val url = "https://credentials.example.test/mcp?token=fixture-value"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failReplyAfterCreate = true
                failListAfterCreate = true
                probes[url] =
                    ProbeMcpOutput(
                        skipped = true,
                        auth = "none",
                        error = "",
                        name = "",
                        privateNetwork = false,
                        reachable = false,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput(url)
            waitForText("Test après l’ajout", substring = true)
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForLostCreateReply(fixture)
            restartProcess()
            waitForText("Fermez ce formulaire et vérifiez la liste.", substring = true)
            compose.onNodeWithText(url).assertDoesNotExist()
            compose.onNodeWithTag("mcp-paste").performTextInput(url)
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            assertEquals(1, fixture.bodies("POST /mcps").size)
            assertEquals(2, fixture.mcps.size)
        }
    }

    @Test
    fun aLostCreationWithATypedTokenRequiresCheckingTheListAfterRestart() {
        val url = "https://typed-token.example.test/mcp"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failReplyAfterCreate = true
                failListAfterCreate = true
                probes[url] =
                    ProbeMcpOutput(
                        auth = "bearer",
                        error = "",
                        name = "Typed token",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput(url)
            val secret = hasText("Jeton d’API") and hasSetTextAction()
            compose.waitUntil(15000) {
                compose.onAllNodes(secret).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(secret).performScrollTo().performTextInput("first-token")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForLostCreateReply(fixture)
            restartProcess()
            waitForText("Fermez ce formulaire et vérifiez la liste.", substring = true)
            compose.onNode(secret).performScrollTo().performTextInput("second-token")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            compose.onNodeWithText("Annuler").performEnabledClick()
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForText("Vérifier la liste des MCP")
            assertEquals(1, fixture.bodies("POST /mcps").size)
        }
    }

    @Test
    fun aLateProbeCanRequireCredentialsBeforeAddingAnUnsentImportRow() {
        val url = "https://late-token-import.example.test/mcp"
        val releaseProbe = java.util.concurrent.CountDownLatch(1)
        val releaseTest = java.util.concurrent.CountDownLatch(1)
        try {
            journey(
                "mcps",
                mcps = listOf(files),
                prepare = {
                    heldProbes[url] = releaseProbe
                    holdTest = releaseTest
                    probes[url] =
                        ProbeMcpOutput(
                            auth = "bearer",
                            error = "",
                            name = "",
                            privateNetwork = false,
                            reachable = true,
                            toolCount = null,
                        )
                },
            ) { fixture, _ ->
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput(
                        """{"mcpServers":{"first":{"command":"printf","args":["first"]},"second":{"url":"$url"}}}"""
                    )
                waitForWrite(fixture, "POST /mcps/probe")
                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                compose.onNodeWithText("Ajouter 2 MCP").performEnabledClick()
                waitForWrite(
                    fixture,
                    "POST /mcps/00000000-0000-4000-8000-0000000c0001/test-at-revision",
                )
                releaseProbe.countDown()
                waitForText("Jeton pour Second")
                releaseTest.countDown()
                waitForText("Renseignez les valeurs manquantes pour Second avant son ajout.")
                assertEquals(1, fixture.bodies("POST /mcps").size)
            }
        } finally {
            releaseProbe.countDown()
            releaseTest.countDown()
        }
    }

    @Test
    fun mcpSearchSurvivesRotationWithoutSavingTheRawQueryAcrossProcessDeath() =
        journey("mcps", mcps = listOf(files)) { _, _ ->
            waitForTag("mcp-${files.id}")
            val label = "Rechercher un nom, une URL ou un outil"
            val query = "https://files.example.com/mcp?token=search-fixture"
            compose.onNodeWithContentDescription("Rechercher").performClick()
            compose.onNodeWithText(label).performTextInput(query)
            waitForText(query)
            rotate()
            waitForText(query)
            restartProcess()
            compose.onNodeWithText(query).assertDoesNotExist()
            waitForTag("mcp-${files.id}")
        }

    @Test
    fun anOldAddSheetCannotProbeWithAnotherInstallationsApi() =
        journey("mcps", mcps = listOf(files), prepare = { secondInstallationAvailable = true }) {
            fixture,
            _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            openSecondInstallation()
            compose.onNodeWithTag("mcp-paste").performTextInput("http://127.0.0.1:41233/mcp")
            waitForText("Autoriser le réseau privé")
            val permission = hasContentDescription("Autoriser le réseau privé")
            compose.onNode(permission).performScrollTo().performEnabledClick()
            compose.mainClock.advanceTimeBy(1000)
            compose.waitForIdle()
            assertFalse(
                fixture.requests.any {
                    it.startsWith("POST /api/installations/second/api/mcps/probe")
                }
            )
        }

    @Test
    fun anUncertainRejectedCreateCanBeDiscardedAfterCheckingTheList() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                rejectPathOverride = true
                loseFirstRejectedCreate = true
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextInput("PATH=fixture printf discarded-request")
            waitForText("Valeur de PATH")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            assertEquals(
                JsonPrimitive("fixture"),
                fixture.bodies("POST /mcps").single()["env"]?.jsonObject?.get("PATH"),
            )
            waitForText("Réponse de création perdue.")
            paste.performTextReplacement("printf discarded-request")
            waitForText("printf discarded-request")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForText("PATH ne peut pas être remplacé.")
            compose
                .onNodeWithText("Vérifier la liste et abandonner la demande")
                .performScrollTo()
                .performEnabledClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Vérifier la liste et abandonner la demande")
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForTag("mcp-page")
            val attempts = fixture.bodies("POST /mcps")
            assertEquals(3, attempts.size)
            assertEquals(attempts[0], attempts[1])
            assertNotEquals(attempts[0]["creationId"], attempts[2]["creationId"])
        }

    @Test
    fun anImportStopsWhenANotificationOpensAnotherInstallation() {
        val firstUrl = "https://scope-change.example.test/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        try {
            journey(
                "mcps",
                mcps = listOf(files),
                prepare = {
                    secondInstallationAvailable = true
                    heldCreates[firstUrl] = release
                },
            ) { fixture, _ ->
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput(
                        """{"mcpServers":{"first":{"url":"$firstUrl"},"second":{"command":"printf","env":{"SECRET":"synthetic-fixture"}}}}"""
                    )
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasText("Ajouter 2 MCP") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Ajouter 2 MCP").performEnabledClick()
                waitForWrite(fixture, "POST /mcps")
                openSecondInstallation()
                release.countDown()
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    !model.state.value.busy
                }
                assertEquals(1, fixture.bodies("POST /mcps").size)
                assertFalse(
                    fixture.requests.any {
                        it.startsWith("POST /api/installations/second/api/mcps")
                    }
                )
                assertFalse(fixture.writes.any { it.first.endsWith("/test-at-revision") })
            }
        } finally {
            release.countDown()
        }
    }

    @Test
    fun refusedOAuthClientOpensTheRegisteredClientSettings() =
        journey(
            "mcps",
            mcps =
                listOf(
                    linear.copy(
                        state = "needs-auth",
                        error =
                            "The provider rejected Cairn's OAuth client metadata. Enter a registered client ID under OAuth settings and connect again.",
                    )
                ),
        ) { fixture, _ ->
            waitForText("Le fournisseur a refusé le client OAuth de Cairn.", substring = true)
            click("Réglages OAuth")
            waitForText("Identifiant du client (facultatif)")
            compose.onNodeWithText("Se connecter").assertIsNotEnabled()
            assertTrue(fixture.bodies("POST /mcps/${linear.id}/connect").isEmpty())
        }

    @Test
    fun missingSlackScopesOpenOAuthSettings() =
        missingSlackSettingOpensOAuthSettings(
            clientId = "fixture-slack-client",
            scopes = "",
            error = "Enter the Slack user scopes approved for your app under OAuth settings.",
            localized = "Saisissez les scopes utilisateur approuvés",
        )

    @Test
    fun missingSlackClientIdOpensOAuthSettings() =
        missingSlackSettingOpensOAuthSettings(
            clientId = "",
            scopes = "search:read.public",
            error = "Enter the Client ID from your Slack app under OAuth settings.",
            localized = "Saisissez l’identifiant du client de votre app Slack",
        )

    private fun missingSlackSettingOpensOAuthSettings(
        clientId: String,
        scopes: String,
        error: String,
        localized: String,
    ) =
        journey(
            "mcps",
            mcps =
                listOf(
                    linear.copy(
                        url = "https://mcp.slack.com/mcp",
                        clientId = clientId,
                        scopes = scopes,
                        state = "error",
                        error = error,
                    )
                ),
        ) { fixture, _ ->
            waitForText(localized, substring = true)
            click("Réglages OAuth")
            waitForText("identifiant et scopes Slack requis", substring = true)
            waitForText("Identifiant du client Slack (requis)")
            waitForText("Scopes approuvés, séparés par des espaces")
            compose.onNodeWithText("Se connecter").assertIsNotEnabled()
            assertTrue(fixture.bodies("POST /mcps/${linear.id}/connect").isEmpty())
        }

    @Test
    fun returningToAnUncertainUrlRequiresCheckingTheList() {
        val first = "https://interrupted.example.test/first"
        val second = "https://interrupted.example.test/second"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failReplyAfterCreate = true
                frozenList = listOf(files)
                val detected =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "OAuth détecté",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = 1,
                    )
                probes[first] = detected
                probes[second] = detected
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextInput(first)
            waitForText("Ajouter et se connecter")
            compose.onNodeWithText("Ajouter et se connecter").performEnabledClick()
            waitForText("Réponse de création perdue.")
            paste.performTextReplacement(second)
            waitForText("Ajouter et se connecter")
            paste.performTextReplacement(first)
            waitForText("Fermez ce formulaire et vérifiez la liste.", substring = true)
            compose.onNodeWithText("Ajouter et se connecter").assertIsNotEnabled()
            paste.performTextReplacement("""{"mcpServers":{"renamed":{"url":"$first"}}}""")
            waitForText("Vérifiez la liste des MCP")
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            compose.onNodeWithText("Annuler").performEnabledClick()
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Réessayer la demande") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Réessayer la demande").performClick()
            compose.waitUntil(15000) { fixture.bodies("POST /mcps").size == 2 }
            fixture.frozenList = null
            waitForTag("mcp-page")
            val attempts = fixture.bodies("POST /mcps")
            assertEquals(attempts[0], attempts[1])
            assertEquals(1, fixture.mcps.count { it.url == first })
        }
    }

    @Test
    fun aLateProbePreservesTheSettingsForRetryingALostCreationReply() {
        val url = "https://retry-fixture.example.com/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failReplyAfterCreate = true
                heldProbes[url] = release
                probes[url] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Late name",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose.onNodeWithTag("mcp-paste").performTextInput(url)
                waitForWrite(fixture, "POST /mcps/probe")
                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                waitForText("répond lentement", substring = true)
                compose.onNodeWithText("Ajouter et tester").performEnabledClick()
                waitForText("Réponse de création perdue.")
                release.countDown()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithText("répond lentement", substring = true)
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                compose
                    .onNodeWithText("Nom")
                    .performScrollTo()
                    .performTextReplacement("Nom modifié après l’échec")
                waitForText("Nom modifié après l’échec")
                waitForText(
                    "La reprise utilise les réglages de la première demande.",
                    substring = true,
                )
                compose.onNodeWithText("Ajouter et tester").performEnabledClick()
                waitForTag("mcp-page")
                val attempts = fixture.bodies("POST /mcps")
                assertEquals(2, attempts.size)
                assertNotNull(attempts.first()["creationId"])
                assertEquals(JsonPrimitive("none"), attempts.first()["auth"])
                assertEquals(attempts.first(), attempts.last())
                assertEquals(2, fixture.mcps.size)
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun anAnonymousImportStillNeedsConsentForAPrivateMcpAddress() {
        val url = "https://private-catalogue.example.test/mcp"
        val blocked =
            ProbeMcpOutput(
                auth = "none",
                error = "Private network access is disabled for this connection.",
                name = "",
                privateNetwork = true,
                reachable = false,
                toolCount = null,
                endpointPrivateNetwork = true,
            )
        val verified = blocked.copy(auth = "oauth", error = "", reachable = true, toolCount = 0)
        journey("mcps", mcps = listOf(files), prepare = { probes[url] = blocked }) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput("""{"mcpServers":{"imported":{"url":"$url"}}}""")

            val networkLabel = "Autoriser le réseau privé pour Imported"
            val anonymousLabel = "Utiliser Imported sans se connecter"
            val network = compose.onNodeWithContentDescription(networkLabel)
            val anonymous = compose.onNodeWithContentDescription(anonymousLabel)
            val add = compose.onNodeWithText("Ajouter le MCP")
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription(networkLabel)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            add.assertIsNotEnabled()
            fixture.probes[url] = verified
            network.performScrollTo().performEnabledClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription(anonymousLabel)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            anonymous.performScrollTo().performEnabledClick()
            fixture.probes[url] = blocked
            network.performScrollTo().performEnabledClick()
            add.assertIsNotEnabled()
            fixture.probes[url] = verified
            network.performScrollTo().performEnabledClick()
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter le MCP") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            add.performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals(JsonPrimitive("none"), created["auth"])
            assertEquals(JsonPrimitive(true), created["allowPrivateNetwork"])
        }
    }

    @Test
    fun aPublicTokenDoesNotNeedPrivateAccessForAnOAuthProvider() {
        val url = "https://mixed-auth.example.test/direct"
        val imported = "https://mixed-auth.example.test/imported"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes[url] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Private network access is disabled for this connection.",
                        name = "",
                        privateNetwork = true,
                        reachable = true,
                        toolCount = null,
                        endpointPrivateNetwork = false,
                    )
                probes[imported] = probes.getValue(url).copy(toolCount = 1)
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextInput("""{"mcpServers":{"mixed":{"url":"$imported"}}}""")
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription("Autoriser le réseau privé pour Mixed")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            compose
                .onNodeWithContentDescription("Utiliser Mixed sans se connecter")
                .performScrollTo()
                .performEnabledClick()
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            val anonymous = fixture.bodies("POST /mcps").single()
            assertEquals(JsonPrimitive("none"), anonymous["auth"])
            assertEquals(JsonPrimitive(false), anonymous["allowPrivateNetwork"])

            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            paste.performTextInput(url)
            waitForText("Autoriser le réseau privé")
            click("Jeton d’API")
            compose
                .onNode(hasText("Jeton d’API") and hasSetTextAction())
                .performScrollTo()
                .performTextInput("fixture-token")
            compose.onNodeWithText("Autoriser le réseau privé").assertDoesNotExist()
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForTag("mcp-page")
            val created = fixture.bodies("POST /mcps").last()
            assertEquals(JsonPrimitive("bearer"), created["auth"])
            assertEquals(JsonPrimitive(false), created["allowPrivateNetwork"])
        }
    }

    @Test
    fun anImportCanStayAnonymousWithAnEmptyPublicToolsCatalogue() {
        val url = "https://public-oauth.example.test/mcp"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes[url] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Catalogue public",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = 0,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput("""{"mcpServers":{"imported":{"url":"$url"}}}""")
            waitForText("Connexion après")
            compose
                .onNodeWithContentDescription("Utiliser Imported sans se connecter")
                .performScrollTo()
                .performEnabledClick()
            compose.onNodeWithText("Connexion après").assertDoesNotExist()
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val saved = fixture.bodies("POST /mcps").single()
            assertEquals(JsonPrimitive("none"), saved["auth"])
            assertEquals(JsonPrimitive(false), saved["allowPrivateNetwork"])
        }
    }

    @Test
    fun aRegisteredOAuthClientBypassesPrivateRegistration() {
        val url = "https://private-registration.example.test/mcp"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes[url] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Enregistrement privé",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                        endpointPrivateNetwork = false,
                        registrationPrivateNetwork = true,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput(url)
            waitForText("OAuth passe par une adresse privée.", substring = true)
            explain("Autoriser le réseau privé")
            waitForText(
                "L’enregistrement automatique OAuth nécessite l’accès au réseau privé.",
                substring = true,
            )
            compose.onNodeWithText("Ajouter et se connecter").assertIsNotEnabled()
            compose
                .onNodeWithText("Client OAuth et scopes", substring = true)
                .performScrollTo()
                .performEnabledClick()
            compose
                .onNodeWithText("Identifiant du client (facultatif)")
                .performScrollTo()
                .performTextInput("registered-client")
            compose.onNodeWithText("Autoriser le réseau privé").assertDoesNotExist()
            compose.onNodeWithText("Ajouter et se connecter").assertIsEnabled()

            compose
                .onNodeWithTag("mcp-paste")
                .performTextReplacement("""{"mcpServers":{"imported":{"url":"$url"}}}""")
            waitForText("Identifiant client pour Imported")
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            compose
                .onNodeWithText("Identifiant client pour Imported")
                .performScrollTo()
                .performTextInput("registered-import-client")
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals(JsonPrimitive("oauth"), created["auth"])
            assertEquals(JsonPrimitive("registered-import-client"), created["clientId"])
            assertEquals(JsonPrimitive(false), created["allowPrivateNetwork"])
        }
    }

    @Test
    fun signingInFromTheListWaitsForTheBrowserAndSaysHowItEnded() =
        journey("mcps") { fixture, _ ->
            waitForTag("mcps-Attention")
            compose.onNodeWithText("Se connecter").performClick()
            waitForWrite(fixture, "POST /mcps/00000000-0000-4000-8000-00000000b001/connect")
            assertEquals(
                JsonPrimitive(true),
                fixture
                    .bodies("POST /mcps/00000000-0000-4000-8000-00000000b001/connect")
                    .single()["native"],
            )
            waitForWrite(fixture, "POST /mcps/00000000-0000-4000-8000-00000000b001/callback")
            assertEquals(listOf(fixture.consentUrl), fixture.browserUrls)
            waitForText("MCP connecté.")
        }

    @Test
    fun aUrlIsProbedSignedInWithTheDetectedOAuthAndOpened() =
        journey(
            "mcps",
            prepare = {
                probes["https://mcp.linear.app/mcp"] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Linear Workspace",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = 12,
                    )
            },
            mcps = listOf(files),
        ) { fixture, opened ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")

            // A private address asks for trust before anything is added.
            compose.onNodeWithTag("mcp-paste").performTextInput("http://192.168.1.40:3333/mcp")
            waitForText("Autoriser le réseau privé")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            compose.onNodeWithTag("mcp-paste").performTextClearance()

            compose.onNodeWithTag("mcp-paste").performTextInput("https://mcp.linear.app/mcp")
            waitForText(
                "Serveur distant · mcp.linear.app a répondu · demande une connexion OAuth · 12 outils"
            )
            compose.onNodeWithText("Détecté", substring = true).assertExists()
            compose.onNodeWithText("Autoriser le réseau privé").assertDoesNotExist()
            compose.onNodeWithText("Linear Workspace").assertExists()
            compose.onNodeWithText("Ajouter et se connecter").performEnabledClick()

            waitForWrite(fixture, "POST /mcps/00000000-0000-4000-8000-0000000c0001/connect")
            val signIn =
                fixture.bodies("POST /mcps/00000000-0000-4000-8000-0000000c0001/connect").single()
            assertEquals(JsonPrimitive(1), signIn["revision"])
            val created = fixture.bodies("POST /mcps").single()
            assertEquals("Linear Workspace", created["name"]?.jsonPrimitive?.content)
            assertEquals("oauth", created["auth"]?.jsonPrimitive?.content)
            assertEquals("https://mcp.linear.app/mcp", created["url"]?.jsonPrimitive?.content)
            assertEquals(JsonPrimitive(false), created["allowPrivateNetwork"])
            assertFalse(created.containsKey("token"))
            assertFalse(
                fixture.writes.any {
                    it.first.startsWith(
                        "POST /mcps/00000000-0000-4000-8000-0000000c0001/test-at-revision"
                    )
                }
            )
            waitForTag("mcp-page")
            assertEquals(
                "mcps/00000000-0000-4000-8000-0000000c0001?section=&oauth=1",
                opened.last(),
            )
            waitForText("MCP connecté.")
        }

    @Test
    fun aCommandIsAddedWithItsEnvironmentTestedAndOpened() =
        journey("mcps", mcps = listOf(files)) { fixture, opened ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    "GITHUB_TOKEN=<token> LOG=info docker run -i --rm ghcr.io/github/github-mcp-server:v1"
                )
            waitForText("Commande · s’exécute dans la VM de l’agent")
            explain("Ajouter un MCP")
            compose.waitForIdle()
            compose.onAllNodes(isRoot()).fetchSemanticsNodes().forEach {}
            println(
                "DBGTXT " +
                    compose
                        .onAllNodesWithText("Collez l’URL", substring = true)
                        .fetchSemanticsNodes()
                        .map { it.config }
            )
            waitForText(
                "Les tests de commande s’exécutent dans le dossier personnel du gestionnaire d’installation.",
                substring = true,
            )
            compose.onNodeWithText("Github").assertExists()
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            compose
                .onNodeWithText("Valeur de GITHUB_TOKEN · stockée chiffrée")
                .performScrollTo()
                .performTextInput("ghp_secret")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()

            waitForWrite(
                fixture,
                "POST /mcps/00000000-0000-4000-8000-0000000c0001/test-at-revision",
            )
            val created = fixture.bodies("POST /mcps").single()
            assertEquals("stdio", created["transport"]?.jsonPrimitive?.content)
            assertEquals("docker", created["command"]?.jsonPrimitive?.content)
            assertEquals(
                listOf("run", "-i", "--rm", "ghcr.io/github/github-mcp-server:v1"),
                created["args"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertEquals(
                buildJsonObject {
                    put("GITHUB_TOKEN", "ghp_secret")
                    put("LOG", "info")
                },
                created["env"],
            )
            assertEquals("none", created["auth"]?.jsonPrimitive?.content)
            waitForTag("mcp-page")
            assertEquals("mcps/00000000-0000-4000-8000-0000000c0001?section=&oauth=", opened.last())
            waitForTag("mcp-page")
            waitForText("Github")
        }

    @Test
    fun aConfigurationImportsTheChosenServersOnceEverySecretIsFilled() =
        journey(
            "mcps",
            mcps = listOf(linear),
            prepare = {
                probes["https://mcp.sentry.dev/mcp"] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Sentry",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b001")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val pasted =
                """{"mcpServers":{""" +
                    """"bad-ftp":{"url":"ftp://example.com/mcp"},""" +
                    """"playwright":{"command":"npx","args":["-y","@playwright/mcp@latest"]},""" +
                    """"github":{"command":"docker","args":["run","-i","ghcr.io/github/github-mcp-server"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"<YOUR_TOKEN>"}},""" +
                    """"sentry":{"url":"https://mcp.sentry.dev/mcp"},""" +
                    """"malformed":{"command":"printf","args":["--port",8080]},""" +
                    """"array-env":{"command":"printf","env":["SETTING=fixture"]},""" +
                    """"object-env-value":{"command":"printf","env":{"SETTING":{"toString":"fixture"}}},""" +
                    """"array-headers":{"url":"https://bad-headers.example.test/mcp","headers":[{"Authorization":"Bearer fixture"}]},""" +
                    """"linear":{"url":"https://mcp.linear.app/mcp"}}}"""
            compose.onNodeWithTag("mcp-paste").performTextInput(pasted)
            waitForText("Configuration client · 9 serveurs trouvés")
            compose.onNodeWithText("Déjà ajouté").assertExists()
            compose
                .onNodeWithText("Les arguments doivent être un tableau de chaînes")
                .assertExists()
            compose
                .onAllNodesWithText("L’environnement doit être un objet nom-valeur")
                .assertCountEquals(2)
            compose.onNodeWithText("Les en-têtes doivent être un objet nom-valeur").assertExists()
            compose.onNodeWithContentDescription("Ajouter Bad Ftp").assertIsNotEnabled()
            waitForText("Connexion après")
            compose.onNodeWithText("Ajouter 3 MCP").assertIsNotEnabled()
            compose.onNodeWithText("Renseignez 1 valeur pour continuer.").assertExists()
            compose
                .onNodeWithText("GITHUB_PERSONAL_ACCESS_TOKEN pour Github")
                .performScrollTo()
                .performTextInput("ghp_secret")
            compose.onNodeWithText("Ajouter 3 MCP").performEnabledClick()

            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            val created =
                fixture.bodies("POST /mcps").associateBy { it["name"]!!.jsonPrimitive.content }
            assertEquals(setOf("Playwright", "Github", "Sentry"), created.keys)
            assertEquals("oauth", created["Sentry"]!!["auth"]?.jsonPrimitive?.content)
            assertEquals(
                buildJsonObject { put("GITHUB_PERSONAL_ACCESS_TOKEN", "ghp_secret") },
                created["Github"]!!["env"],
            )
            val tested = fixture.writes.map { it.first }.filter { it.endsWith("/test-at-revision") }
            assertEquals(2, tested.size)
        }

    @Test
    fun anActiveEffectFilterCanBeClearedAfterATestRemovesAnnotations() =
        journey("mcps/${files.id}?section=Tools&oauth=", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-tool-delete_file")
            compose
                .onNode(
                    hasText("Destructif") and
                        hasClickAction() and
                        !hasTestTag("mcp-tool-delete_file")
                )
                .performScrollTo()
                .performClick()
            fixture.mcps[0] =
                files.copy(tools = listOf(tool("ping")), checkedAt = System.currentTimeMillis())
            compose.mainClock.advanceTimeBy(3500)
            waitForText("Aucun outil ne correspond.")
            compose.onNodeWithText("Tout effet").performScrollTo().performClick()
            waitForTag("mcp-tool-ping")
        }

    @Test
    fun toolsFollowAnExplicitPolicyAndAreSavedWithTheRevision() =
        journey("mcps/00000000-0000-4000-8000-00000000b004?section=&oauth=") { fixture, _ ->
            waitForTag("mcp-page")
            compose.onNodeWithTag("mcp-tile-tools").performClick()
            waitForText("Tous les outils, y compris les nouveaux")
            compose
                .onNode(hasTestTag("mcp-tool-read_file") and hasText("Lecture seule"))
                .assertExists()
            compose.onNode(hasTestTag("mcp-tool-write_file") and hasText("Écrit")).assertExists()
            compose
                .onNode(hasTestTag("mcp-tool-delete_file") and hasText("Destructif"))
                .assertExists()

            click("Seulement ceux que je choisis")
            compose.onNodeWithTag("mcp-save-bar").assertExists()
            compose.onNodeWithTag("mcp-tool-delete_file").performScrollTo().performClick()
            compose.onNodeWithText("● 1 modification non enregistrée").assertExists()
            compose.onNodeWithText("Enregistrer").performClick()

            waitForWrite(fixture, "PUT /mcps/00000000-0000-4000-8000-00000000b004")
            val command = fixture.bodies("PUT /mcps/00000000-0000-4000-8000-00000000b004").single()
            assertEquals(4L, command["revision"]?.jsonPrimitive?.long)
            val payload = command["connection"]!!.jsonObject
            assertEquals(
                listOf("read_file", "write_file"),
                payload["enabledTools"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertFalse(payload.containsKey("env"))
            assertFalse(payload.containsKey("token"))
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty()
            }
            // Saving resets the state: a connection that worked is tested again.
            waitForWrite(
                fixture,
                "POST /mcps/00000000-0000-4000-8000-00000000b004/test-at-revision",
            )
        }

    @Test
    fun aLargeCatalogueIsPickedFromNothingAndAtMost500Tools() {
        val large =
            files.copy(
                tools =
                    (0 until 300).map { tool("fam_alpha_$it") } +
                        (0 until 300).map { tool("fam_beta_$it") }
            )
        journey(
            "mcps/00000000-0000-4000-8000-00000000b004?section=Tools&oauth=",
            mcps = listOf(large),
        ) { fixture, _ ->
            waitForText("Seulement ceux que je choisis")
            compose.onNodeWithTag("mcp-tool-fam_alpha_0").assertIsNotEnabled()
            compose.onNodeWithContentDescription("Tous les outils Alpha").assertIsNotEnabled()
            click("Seulement ceux que je choisis")
            waitForText("0 sur 500 outils au plus")
            // Fold both families, then pick them whole: 600 tools.
            compose.onNodeWithText("Alpha").performScrollTo().performClick()
            compose.onNodeWithText("Beta").performScrollTo().performClick()
            compose.onNodeWithContentDescription("Tous les outils Alpha").performClick()
            compose.onNodeWithContentDescription("Tous les outils Beta").performClick()
            waitForText("600 sur 500 outils au plus")
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                model.state.value.error ==
                    "Choisissez au plus 500 outils, ou « Tous les outils, y compris les nouveaux »."
            }
            assertFalse(fixture.writes.any { it.first.startsWith("PUT ") })
            explain("Limite d’outils")
            waitForText(
                "600 sur 500 outils au plus. Pour en donner davantage aux agents, choisissez « Tous les outils, y compris les nouveaux »."
            )
        }
    }

    @Test
    fun aChangeMadeElsewhereWhileEditingIsAConflictNotARevert() =
        journey("mcps/00000000-0000-4000-8000-00000000b004?section=&oauth=") { fixture, _ ->
            waitForTag("mcp-page")
            compose.onNodeWithContentDescription("Disponible pour les agents").performClick()
            compose.onNodeWithTag("mcp-save-bar").assertExists()

            // Someone renames the connection elsewhere; the page refreshes while it is edited.
            val index =
                fixture.mcps.indexOfFirst { it.id == "00000000-0000-4000-8000-00000000b004" }
            fixture.mcps[index] = fixture.mcps[index].copy(name = "Fichiers partagés", revision = 9)
            compose.runOnUiThread { model.perform { refresh() } }
            waitForText("Fichiers partagés")
            compose.onNodeWithTag("mcp-save-bar").assertExists()
            compose.onNodeWithText("Enregistrer").performClick()

            waitForWrite(fixture, "PUT /mcps/00000000-0000-4000-8000-00000000b004")
            val command = fixture.bodies("PUT /mcps/00000000-0000-4000-8000-00000000b004").single()
            assertEquals(4L, command["revision"]?.jsonPrimitive?.long)
            assertEquals(
                "Fichiers",
                command["connection"]!!.jsonObject["name"]?.jsonPrimitive?.content,
            )
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                model.state.value.error == "Ce MCP a changé entre-temps. Rechargez-le."
            }
            assertEquals("Fichiers partagés", fixture.mcps[index].name)
        }

    @Test
    fun rejectedCredentialsAreFixedInTheSignInSectionNeverByOAuth() =
        journey(
            "mcps",
            mcps =
                listOf(
                    docs.copy(state = "needs-auth", error = ""),
                    notes.copy(
                        transport = "http",
                        url = "https://notes.example.com/mcp",
                        command = "",
                        args = emptyList(),
                        state = "needs-auth",
                    ),
                ),
        ) { _, opened ->
            waitForTag("mcps-Attention")
            compose
                .onNodeWithText(
                    "Le serveur a refusé le jeton enregistré. Remplacez-le pour que les agents puissent appeler ses outils."
                )
                .assertExists()
            compose
                .onNodeWithText(
                    "Le serveur demande maintenant des identifiants. Choisissez comment Cairn se connecte."
                )
                .assertExists()
            compose.onNodeWithText("Se connecter").assertDoesNotExist()
            compose.onNodeWithText("Remplacer le jeton").assertExists()
            compose.onNodeWithText("Choisir la connexion").performClick()
            assertEquals(
                "mcps/00000000-0000-4000-8000-00000000b003?section=SignIn&oauth=",
                opened.last(),
            )
        }

    @Test
    fun aFailedSignInStartContinuesOnTheCreatedConnection() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failConnect = true
                probes["https://mcp.linear.app/mcp"] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Linear",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, opened ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("https://mcp.linear.app/mcp")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et se connecter") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter et se connecter").performEnabledClick()

            waitForTag("mcp-page")
            assertEquals("mcps/00000000-0000-4000-8000-0000000c0001?section=&oauth=", opened.last())
            assertEquals(1, fixture.bodies("POST /mcps").size)
            assertEquals("Fournisseur OAuth injoignable.", model.state.value.error)
            compose.onNodeWithTag("mcp-add-sheet").assertDoesNotExist()
        }

    @Test
    fun aRetriedImportCreatesOnlyWhatWasNotCreated() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failCreate += "Time"
                failListAfterCreate = true
            },
        ) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            val original =
                """{"mcpServers":{"playwright":{"command":"npx","args":["-y","@playwright/mcp@latest"]},"time":{"command":"uvx","args":["mcp-server-time"]}}}"""
            paste.performTextInput(original)
            waitForText("Ajouter 2 MCP")
            compose.onNodeWithText("Ajouter 2 MCP").performEnabledClick()
            // A background list failure can replace the creation error before it is rendered.
            waitForModel {
                "Time" !in fixture.failCreate && !model.state.value.busy
            }
            paste.performTextReplacement(
                original.replace("mcp-server-time\"", "mcp-server-time\",\"--fixed\"")
            )
            waitForText("uvx mcp-server-time --fixed")
            waitForText("Déjà ajouté")
            compose.onNodeWithContentDescription("Ajouter Playwright").assertIsNotEnabled()
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            assertEquals(
                listOf("Playwright", "Time", "Time"),
                fixture.bodies("POST /mcps").map { it["name"]!!.jsonPrimitive.content },
            )
            assertEquals(1, fixture.mcps.count { it.name == "Playwright" })
        }

    @Test
    fun pastedServersGetPrivateAccessOnlyWhenAllowedAndUnsupportedHeadersStayOut() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"keyed":{"url":"https://a.example.com/mcp","headers":{"X-API-Key":"abc"}},""" +
                        """"nas":{"url":"http://192.168.1.50/mcp"}}}"""
                )
            waitForText("En-têtes non pris en charge")
            compose.onNodeWithContentDescription("Ajouter Keyed").assertIsOff().assertIsNotEnabled()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.bodies("POST /mcps/probe").isNotEmpty()
            }
            compose
                .onNodeWithText(
                    "Autorisez le réseau privé pour les serveurs qui en ont besoin, ou retirez-les."
                )
                .assertExists()
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            assertEquals(
                listOf("http://192.168.1.50/mcp" to false),
                fixture.bodies("POST /mcps/probe").map {
                    it["url"]!!.jsonPrimitive.content to
                        it["allowPrivateNetwork"]!!.jsonPrimitive.boolean
                },
            )

            compose
                .onNodeWithContentDescription("Autoriser le réseau privé pour Nas")
                .performScrollTo()
                .performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.bodies("POST /mcps/probe").size == 2
            }
            assertTrue(
                fixture
                    .bodies("POST /mcps/probe")
                    .last()["allowPrivateNetwork"]!!
                    .jsonPrimitive
                    .boolean
            )
            // The new probe is awaited before adding.
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter le MCP") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            val created = fixture.bodies("POST /mcps").single()
            assertEquals("Nas", created["name"]?.jsonPrimitive?.content)
            assertEquals(JsonPrimitive(true), created["allowPrivateNetwork"])
        }

    @Test
    fun anImportWaitsForEachSelectedServersSignInCheck() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                heldProbes["https://slow.example.com/mcp"] = release
                probes["https://slow.example.com/mcp"] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Slow",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput(
                        """{"mcpServers":{"slow":{"url":"https://slow.example.com/mcp"}}}"""
                    )
                waitForText("Vérification de la connexion de chaque serveur…")
                compose.onNodeWithText("Vérification…").assertExists()
                compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            } finally {
                release.countDown()
            }

            waitForText("Connexion après")
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            // The detected sign-in was saved: it was known before adding.
            assertEquals(
                "oauth",
                fixture.bodies("POST /mcps").single()["auth"]?.jsonPrimitive?.content,
            )
        }
    }

    @Test
    fun aPastedServerAskingForATokenGetsOneBeforeItIsAdded() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes["https://api.example.com/mcp"] =
                    ProbeMcpOutput(
                        auth = "bearer",
                        error = "",
                        name = "API",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"api":{"url":"https://api.example.com/mcp"}}}"""
                )
            waitForText("1 à remplir")
            compose.onNodeWithText("Prêt").assertDoesNotExist()
            compose.onNodeWithText("Renseignez 1 valeur pour continuer.").assertExists()
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            compose.onNodeWithText("Jeton pour Api").performScrollTo().performTextInput("tok")
            compose.onNodeWithText("Ajouter le MCP").assertIsEnabled()
            // A server without a name cannot be added.
            compose.onNodeWithText("Nom de api").performScrollTo().performTextClearance()
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            compose.onNodeWithText("Nom de api").performTextInput("API interne")
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            val created = fixture.bodies("POST /mcps").single()
            assertEquals("bearer", created["auth"]?.jsonPrimitive?.content)
            assertEquals("API interne", created["name"]?.jsonPrimitive?.content)
            assertEquals("tok", created["token"]?.jsonPrimitive?.content)
        }

    @Test
    fun removingCredentialsWhileEditingKeepsTheEditsSavable() {
        val tool =
            Mcp(
                signedIn = false,
                id = "00000000-0000-4000-8000-00000000b006",
                checkedAt = null,
                name = "Mon outil",
                transport = "stdio",
                command = "node",
                envKeys = listOf("TOKEN"),
                enabled = true,
                state = "connected",
                enabledTools = null,
            )
        journey("mcps/${tool.id}?section=&oauth=", mcps = listOf(tool)) { fixture, _ ->
            waitForTag("mcp-page")
            compose.onNodeWithText("Serveur").performClick()
            compose
                .onNodeWithText("Valeur (vide = conserver)")
                .performScrollTo()
                .performTextInput("replacement-fixture")
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithContentDescription("Disponible pour les agents").performClick()
            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNodeWithText("Retirer les identifiants").performClick()
            waitForText("Retirer les identifiants ?")
            compose.onNodeWithText("Confirmer").performClick()
            waitForWrite(fixture, "POST /mcps/${tool.id}/disconnect")
            // The page refreshes after the disconnect: save once that is over.
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy &&
                    compose
                        .onAllNodesWithText("Retirer les identifiants ?")
                        .fetchSemanticsNodes()
                        .isEmpty()
            }

            compose.onNodeWithTag("mcp-save-bar").assertExists()
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/${tool.id}")
            val command = fixture.bodies("PUT /mcps/${tool.id}").single()
            // The revision the disconnect made: no conflict.
            assertEquals(1L, command["revision"]?.jsonPrimitive?.long)
            val payload = command["connection"]!!.jsonObject
            assertEquals(JsonPrimitive(false), payload["enabled"])
            assertEquals(JsonArray(emptyList()), payload["removeEnv"])
            assertEquals(
                buildJsonObject { put("TOKEN", "replacement-fixture") },
                payload["env"],
            )
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty()
            }
            assertNull(model.state.value.error)
        }
    }

    @Test
    fun settingsAreReadOnlyUntilTheSaveFinishes() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps/${notes.id}?section=Server&oauth=",
            mcps = listOf(notes),
            prepare = { heldUpdates[notes.id] = release },
        ) { fixture, _ ->
            try {
                waitForText("Nom")
                val name = compose.onNodeWithText("Nom")
                name.performTextReplacement("Pending name")
                compose.onNodeWithText("Enregistrer").performClick()
                waitForWrite(fixture, "PUT /mcps/${notes.id}")
                name.assertIsNotEnabled()
            } finally {
                release.countDown()
            }
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty() &&
                    !model.state.value.busy
            }
            compose.onNodeWithText("Nom").assertIsEnabled()
        }
    }

    @Test
    fun savingDoesNotTestOnAnInstallationOpenedByANotification() {
        val release = java.util.concurrent.CountDownLatch(1)
        try {
            journey(
                "mcps/${files.id}?section=Server&oauth=",
                mcps = listOf(files),
                prepare = {
                    secondInstallationAvailable = true
                    heldUpdates[files.id] = release
                },
            ) { fixture, _ ->
                waitForText("Nom")
                compose.onNodeWithText("Nom").performTextReplacement("Fichiers renommés")
                compose.onNodeWithText("Enregistrer").performClick()
                waitForWrite(fixture, "PUT /mcps/${files.id}")
                openSecondInstallation()
                release.countDown()
                waitForModel {
                    !model.state.value.busy
                }
                assertFalse(fixture.writes.any { it.first.endsWith("/test-at-revision") })
                assertFalse(model.state.value.notice == "MCP enregistré")
            }
        } finally {
            release.countDown()
        }
    }

    @Test
    fun aSavedCommandAppearsInTheListEvenIfRefreshingFails() =
        journey(
            "mcps/${notes.id}?section=Server&oauth=",
            mcps = listOf(notes),
            prepare = { failListAfterUpdate = true },
        ) { fixture, _ ->
            waitForText("Nom")
            compose.onNodeWithText("Nom").performTextReplacement("Notes enregistrées")
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/${notes.id}")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            assertEquals("Notes enregistrées", model.state.value.mcps.single().name)
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithContentDescription("Retour").performClick()
            waitForTag("mcp-${notes.id}")
            waitForText("Notes enregistrées")
        }

    @Test
    fun aReplacedTokenIsTestedAfterSavingEvenWhenRefreshFails() =
        journey(
            "mcps/00000000-0000-4000-8000-00000000b002?section=SignIn&oauth=",
            mcps = listOf(docs.copy(state = "needs-auth", error = "")),
            prepare = { failListAfterUpdate = true },
        ) { fixture, _ ->
            waitForText("Nouveau jeton (vide = conserver)")
            compose
                .onNodeWithText("Nouveau jeton (vide = conserver)")
                .performScrollTo()
                .performTextInput("new-token")
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/00000000-0000-4000-8000-00000000b002")
            assertEquals(
                "new-token",
                fixture
                    .bodies("PUT /mcps/00000000-0000-4000-8000-00000000b002")
                    .single()["connection"]!!
                    .jsonObject["token"]
                    ?.jsonPrimitive
                    ?.content,
            )
            waitForWrite(
                fixture,
                "POST /mcps/00000000-0000-4000-8000-00000000b002/test-at-revision",
            )
            assertEquals(
                JsonPrimitive(docs.revision + 1),
                fixture.bodies("POST /mcps/${docs.id}/test-at-revision").single()["revision"],
            )
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            assertNull(model.state.value.error)
            val tested = model.state.value.mcps.single()
            assertEquals("connected", tested.state)
            assertEquals(listOf("ping"), tested.tools.map { it.name })
        }

    @Test
    fun addingAnAddressAlreadyInUseWarnsButStaysPossible() =
        journey("mcps", mcps = listOf(files)) { _, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("https://files.example.com/mcp")
            waitForText("Fichiers utilise déjà cette URL. L’ajouter crée une deuxième connexion.")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
        }

    @Test
    fun variablesOfAnEarlierCommandLineAreNeverSaved() =
        journey("mcps", mcps = listOf(files)) { fixture, opened ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("API_KEY=sk-123 npx some-mcp")
            waitForText("Valeur de API_KEY")

            // A URL replaces the command: its variables do not follow.
            compose.onNodeWithTag("mcp-paste").performTextClearance()
            compose.onNodeWithTag("mcp-paste").performTextInput("https://api.example.com/mcp")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForTag("mcp-page")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals("http", created["transport"]?.jsonPrimitive?.content)
            assertFalse(created.containsKey("env"))
        }

    @Test
    fun anotherCommandLineKeepsOnlyTheNamesOfHandAddedVariables() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("GITHUB_TOKEN=x npx github-mcp")
            waitForText("Valeur de GITHUB_TOKEN")

            // The keyboard can resize the sheet after the first scroll. Only repeat the scroll.
            val addVariable = compose.onNodeWithText("Ajouter une variable")
            compose.waitUntil("Ajouter une variable is displayed", 15000) {
                addVariable.performScrollTo().isDisplayed()
            }
            addVariable.assertIsEnabled().performSemanticsAction(SemanticsActions.OnClick)

            waitForText("Nom de la variable 2")
            compose
                .onNodeWithText("Nom de la variable 2")
                .performScrollTo()
                .performTextInput("EXTRA")
            compose.onNodeWithText("Valeur de EXTRA").performScrollTo().performTextInput("y")

            compose
                .onNodeWithTag("mcp-paste")
                .performTextReplacement("EXTRA=<TOKEN> npx other-package")
            waitForText("Other Package")
            // The pasted assignment takes over the name, without the value typed for the other
            // command.
            compose.onNodeWithText("Nom de la variable 2").assertDoesNotExist()
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()

            compose.onNodeWithTag("mcp-paste").performTextReplacement("npx other-package --first")
            click("Ajouter une variable")
            compose
                .onNodeWithText("Nom de la variable 1")
                .performScrollTo()
                .performTextInput("EXTRA")
            compose.onNodeWithText("Valeur de EXTRA").performScrollTo().performTextInput("y")
            compose.onNodeWithTag("mcp-paste").performTextReplacement("npx @playwright/mcp")
            waitForText("Playwright")
            compose.onNodeWithText("Valeur de GITHUB_TOKEN").assertDoesNotExist()
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            compose
                .onNodeWithText("Valeur de EXTRA · stockée chiffrée")
                .performScrollTo()
                .performTextInput("z")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            assertEquals(
                buildJsonObject { put("EXTRA", "z") },
                fixture.bodies("POST /mcps").single()["env"],
            )
        }

    @Test
    fun leavingForAnAgentWithUnsavedEditsAsksFirst() =
        journey("mcps/00000000-0000-4000-8000-00000000b004?section=Server&oauth=") { fixture, opened
            ->
            waitForText("Nom")
            assertFalse(fixture.focusedContent)
            compose.onNodeWithText("Nom").performTextReplacement("Nom provisoire")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.focusedContent
            }
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithText("Tester").assertIsNotEnabled()
            compose.onNodeWithTag("mcp-tile-agents").performClick()
            waitForTag("mcp-agent-$writer")
            val before = opened.size

            compose.onNodeWithContentDescription("Modifier l’accès de Rédactrice").performClick()
            waitForText("Abandonner les modifications ?")
            assertEquals(before, opened.size)
            compose.onNodeWithText("Continuer la modification").performClick()
            compose.onNodeWithTag("mcp-save-bar").assertExists()

            compose.onNode(hasText("Agents") and hasClickAction()).performScrollTo().performClick()
            waitForText("Abandonner les modifications ?")
            compose.onNodeWithText("Abandonner").performClick()
            compose.waitUntil(15000) { opened.size > before }
            assertEquals("agents", opened.last())
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !fixture.focusedContent
            }
        }

    @Test
    fun aLateRefreshNeverTakesThePageBackARevision() =
        journey("mcps/00000000-0000-4000-8000-00000000b004?section=&oauth=") { fixture, _ ->
            val id = "00000000-0000-4000-8000-00000000b004"
            waitForTag("mcp-page")
            // The list keeps answering revision 4, as a refresh started before saving would.
            fixture.frozenList = fixture.mcps.toList()
            val agentCount = compose.onNodeWithTag("mcp-tile-agents")
            agentCount.assert(!hasText("0"))
            compose.onNodeWithContentDescription("Disponible pour les agents").performClick()
            agentCount.assert(hasText("0"))
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/$id")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy &&
                    compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty()
            }

            waitForText("Désactivé")
            compose.onNodeWithTag("mcp-tile-agents").assert(hasText("0"))
            compose.onNodeWithContentDescription("Disponible pour les agents").performClick()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.bodies("PUT /mcps/$id").size == 2
            }
            assertEquals(
                listOf(4L, 5L),
                fixture.bodies("PUT /mcps/$id").map { it["revision"]!!.jsonPrimitive.long },
            )
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            assertNull(model.state.value.error)
        }

    @Test
    fun signInUsesTheSavedRevisionWhenTheListIsBehind() =
        journey(mcpRoute(linear.id, McpSection.Server), mcps = listOf(linear)) { fixture, _ ->
            waitForTag("mcp-page")
            fixture.frozenList = fixture.mcps.toList()
            compose.onNodeWithText("Nom").performTextReplacement("Linear mis à jour")
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/${linear.id}")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }
            compose.onNodeWithContentDescription("Retour").performClick()
            waitForText("Linear mis à jour")
            compose.onNodeWithText("Se connecter").performClick()
            waitForWrite(fixture, "POST /mcps/${linear.id}/callback")
            val request = fixture.bodies("POST /mcps/${linear.id}/connect").single()
            assertEquals(JsonPrimitive(linear.revision + 1), request["revision"])
            assertEquals(listOf(fixture.consentUrl), fixture.browserUrls)
        }

    @Test
    fun aServerFromTheLatestMcpPollShowsADuplicateWarning() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            // Added elsewhere: the MCP-only poll updates the shared connection list.
            fixture.mcps += linear
            waitForTag("mcp-00000000-0000-4000-8000-00000000b001")
            assertTrue(model.state.value.mcps.any { it.id == linear.id })
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("https://mcp.linear.app/mcp")
            waitForText("Linear utilise déjà cette URL. L’ajouter crée une deuxième connexion.")
        }

    @Test
    fun legacySseServersAreNeitherChosenNorProbed() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"old":{"type":"sse","url":"https://old.example.com/sse"}}}"""
                )
            waitForText("SSE non pris en charge")
            compose.onNodeWithContentDescription("Ajouter Old").assertIsOff().assertIsNotEnabled()
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            assertTrue(fixture.bodies("POST /mcps/probe").isEmpty())
        }

    @Test
    fun thePrivateSwitchOfAPastedServerStaysWhileItIsCheckedAgain() {
        val url = "https://intranet.example.com/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                // The name looks public; only the probe finds a private address.
                probes[url] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "",
                        name = "Intranet",
                        privateNetwork = true,
                        reachable = true,
                        toolCount = 2,
                    )
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput("""{"mcpServers":{"intranet":{"url":"$url"}}}""")
                val toggle = "Autoriser le réseau privé pour Intranet"
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithContentDescription(toggle)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }

                // Allowing it checks the server again; the switch stays during that check.
                fixture.heldProbes[url] = release
                compose.onNodeWithContentDescription(toggle).performScrollTo().performEnabledClick()
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    fixture.bodies("POST /mcps/probe").size == 2
                }
                compose.onNodeWithText("Vérification…").assertExists()
                compose.onNodeWithContentDescription(toggle).assertExists().assertIsOn()
            } finally {
                release.countDown()
            }
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter le MCP") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
        }
    }

    @Test
    fun signingInAgainWaitsForUnsavedEditsToBeSaved() =
        journey("mcps/00000000-0000-4000-8000-00000000b001?section=&oauth=") { _, _ ->
            waitForTag("mcp-page")
            val menuSignIn =
                (hasText("Se connecter") or hasText("Se reconnecter")) and hasAnyAncestor(isPopup())
            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNode(menuSignIn).assertIsEnabled().performClick()
            // The fixture's provider answers at once: the sign-in ends before the edit.
            waitForText("MCP connecté.")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy
            }

            // Edited client settings are not used before they are saved.
            compose.onNodeWithContentDescription("Disponible pour les agents").performClick()
            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNode(menuSignIn).assertIsNotEnabled()
        }

    @Test
    fun aSlowProbeStopsBlockingAfterAWhileAndStillUpdatesTheSignIn() {
        val url = "https://slow.example.com/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                heldProbes[url] = release
                probes[url] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Slow",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose.onNodeWithTag("mcp-paste").performTextInput(url)
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    fixture.bodies("POST /mcps/probe").isNotEmpty()
                }
                waitForText("vérification de slow.example.com…", substring = true)
                compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()

                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                waitForText(
                    "slow.example.com répond lentement · vous pouvez l’ajouter avec la connexion choisie",
                    substring = true,
                )
                compose.onNodeWithText("Ajouter et tester").assertIsEnabled()
            } finally {
                release.countDown()
            }
            // The late answer still pre-selects the detected sign-in.
            waitForText("Ajouter et se connecter")
        }
    }

    @Test
    fun replacingAPastedUrlRequiresTheNewServersToken() {
        val first = "https://token.example.com/first"
        val second = "https://token.example.com/second"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                for (url in listOf(first, second)) {
                    probes[url] =
                        ProbeMcpOutput(
                            auth = "bearer",
                            error = "",
                            name = "",
                            privateNetwork = false,
                            reachable = true,
                            toolCount = null,
                        )
                }
            },
        ) { _, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            val add = compose.onNodeWithText("Ajouter et tester")
            paste.performTextInput(first)
            waitForText("Serveur distant · token.example.com a répondu · demande un jeton")
            compose
                .onNode(hasText("Jeton d’API") and hasSetTextAction())
                .performScrollTo()
                .performTextInput("first-endpoint-fixture-token")
            add.assertIsEnabled()
            paste.performScrollTo().performTextReplacement(second)
            waitForText("Serveur distant · token.example.com a répondu · demande un jeton")
            add.assertIsNotEnabled()
        }
    }

    @Test
    fun aLateProbeDoesNotChangeWhatHappensAfterCreation() {
        val url = "https://late.example.com/mcp"
        val probe = java.util.concurrent.CountDownLatch(1)
        val create = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                heldProbes[url] = probe
                heldCreates[url] = create
                probes[url] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose.onNodeWithTag("mcp-paste").performTextInput(url)
                waitForWrite(fixture, "POST /mcps/probe")
                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                compose.onNodeWithText("Ajouter et tester").performEnabledClick()
                waitForWrite(fixture, "POST /mcps")
                compose.onNodeWithTag("mcp-paste").assertIsNotEnabled()
                probe.countDown()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithText("répond lentement", substring = true)
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                compose
                    .onNodeWithText("demande une connexion OAuth", substring = true)
                    .assertDoesNotExist()
                create.countDown()
                val id = "00000000-0000-4000-8000-0000000c0001"
                waitForWrite(fixture, "POST /mcps/$id/test-at-revision")
                assertEquals(
                    "none",
                    fixture.bodies("POST /mcps").single()["auth"]?.jsonPrimitive?.content,
                )
                assertTrue(fixture.bodies("POST /mcps/$id/connect").isEmpty())
            } finally {
                probe.countDown()
                create.countDown()
            }
        }
    }

    @Test
    fun slowProbesStopBlockingAnImportAfterAWhile() {
        val url = "https://slow.example.com/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                heldProbes[url] = release
                probes[url] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "Slow",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { _, _ ->
            try {
                waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput("""{"mcpServers":{"slow":{"url":"$url"}}}""")
                waitForText("Vérification de la connexion de chaque serveur…")
                compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()

                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                waitForText(
                    "Certains serveurs répondent lentement : ils sont ajoutés sans connexion détectée."
                )
                compose.onNodeWithText("Ajouter le MCP").assertIsEnabled()
            } finally {
                release.countDown()
            }
            // A late answer still updates the row.
            waitForText("Connexion après")
        }
    }

    @Test
    fun probeErrorsKeepVerifiedSignInDistinctFromAnUndetectedOne() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes["https://query.example.test/mcp?hint=fixture"] =
                    ProbeMcpOutput(
                        skipped = true,
                        auth = "none",
                        error = "",
                        name = "",
                        privateNetwork = false,
                        reachable = false,
                        toolCount = null,
                    )
                probes["https://timeout.example.test/mcp"] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Le serveur a mis trop de temps à répondre.",
                        name = "",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
                probes["https://oauth-timeout.example.test/mcp"] =
                    probes
                        .getValue("https://timeout.example.test/mcp")
                        .copy(auth = "oauth", reachable = false)
                probes["https://bearer-timeout.example.test/mcp"] =
                    probes.getValue("https://timeout.example.test/mcp").copy(auth = "bearer")
                probes["https://private-oauth.example.test/mcp"] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Private network access is disabled for this connection.",
                        name = "",
                        privateNetwork = true,
                        reachable = true,
                        toolCount = 1,
                    )
            },
        ) { _, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextInput(
                """{"mcpServers":{"query":{"url":"https://query.example.test/mcp?hint=fixture"}}}"""
            )
            waitForText("Test après l’ajout")
            compose.onNodeWithText("Le serveur n’a pas répondu.").assertDoesNotExist()
            paste.performTextReplacement("https://timeout.example.test/mcp")
            waitForText("Le serveur a mis trop de temps à répondre.", substring = true)
            compose.onNodeWithText("Détecté").assertDoesNotExist()
            paste.performTextReplacement("https://oauth-timeout.example.test/mcp")
            waitForText("Ajouter et se connecter")
            compose.onNodeWithText("Ajouter et se connecter").assertIsEnabled()
            waitForText("Le serveur a mis trop de temps à répondre.", substring = true)
            paste.performTextReplacement("https://private-oauth.example.test/mcp")
            waitForText("Autoriser le réseau privé")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            click("Aucune")
            compose.onNodeWithText("Autoriser le réseau privé").assertDoesNotExist()
            compose.onNodeWithText("Ajouter et tester").assertIsEnabled()
            paste.performTextReplacement(
                """{"mcpServers":{"required-token":{"url":"https://bearer-timeout.example.test/mcp"}}}"""
            )
            waitForText("Jeton pour Required Token")
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
        }

    @Test
    fun aDetectedBatchTokenMustBeReenteredAfterRestartWhenDetectionFails() {
        val url = "https://batch-token.example.test/mcp"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes[url] =
                    ProbeMcpOutput(
                        auth = "bearer",
                        error = "",
                        name = "",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput("""{"mcpServers":{"batch-token":{"url":"$url"}}}""")
            val label = "Jeton pour Batch Token"
            val token = compose.onNode(hasText(label) and hasSetTextAction())
            val add = compose.onNodeWithText("Ajouter le MCP")
            waitForText(label)
            token.performScrollTo().performTextInput("initial-fixture")
            add.assertIsEnabled()

            fixture.probes.remove(url)
            restartProcess()
            waitForText("Aucune réponse")
            add.assertIsNotEnabled()
            token.performScrollTo().performTextInput("replacement-fixture")
            add.performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals(JsonPrimitive("bearer"), created["auth"])
            assertEquals(JsonPrimitive("replacement-fixture"), created["token"])
        }
    }

    @Test
    fun aLateBatchProbeKeepsTheOriginalRequestAfterAResponseIsLost() {
        val url = "https://retry-batch.example.com/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failReplyAfterCreate = true
                failListAfterCreate = true
                heldProbes[url] = release
                probes[url] =
                    ProbeMcpOutput(
                        auth = "bearer",
                        error = "",
                        name = "",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput("""{"mcpServers":{"retry":{"url":"$url"}}}""")
                waitForWrite(fixture, "POST /mcps/probe")
                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
                waitForLostCreateReply(fixture)
                release.countDown()
                rotate()
                waitForTag("mcp-add-sheet")
                compose.onNodeWithText("Ajouter le MCP").assertIsEnabled().performClick()
                compose.waitUntil(15000) {
                    compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
                }
                val attempts = fixture.bodies("POST /mcps")
                assertEquals(2, attempts.size)
                assertEquals(JsonPrimitive("none"), attempts.last()["auth"])
                assertEquals(attempts.first(), attempts.last())
                assertEquals(2, fixture.mcps.size)
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun aPublicCatalogueCanRetryAnImportWithoutGrantingPrivateAccess() {
        val url = "https://public-catalogue.example.test/mcp"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                failReplyAfterCreate = true
                failListAfterCreate = true
                probes[url] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Private network access is disabled for this connection.",
                        name = "",
                        privateNetwork = true,
                        reachable = true,
                        toolCount = 1,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"catalogue":{"url":"$url","headers":{"Authorization":"Bearer fixture-value"}}}}"""
                )
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter le MCP") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            waitForLostCreateReply(fixture)
            rotate()
            compose.onNodeWithText("Ajouter le MCP").assertIsEnabled().performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            val attempts = fixture.bodies("POST /mcps")
            assertEquals(2, attempts.size)
            assertEquals(JsonPrimitive(false), attempts.first()["allowPrivateNetwork"])
            assertEquals(attempts.first(), attempts.last())
            assertEquals(2, fixture.mcps.size)
        }
    }

    @Test
    fun anUnsentStanzaAddedElsewhereIsNotRetried() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                heldCreates[""] = release
                failCreate.add("First")
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-${files.id}")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput(
                        """{"mcpServers":{"first":{"command":"node","args":["first.js"]},"second":{"command":"node","args":["second.js"]}}}"""
                    )
                compose.onNodeWithText("Ajouter 2 MCP").performEnabledClick()
                waitForWrite(fixture, "POST /mcps")
                fixture.mcps.add(notes.copy(command = "node", args = listOf("second.js")))
                release.countDown()
                waitForText("Le serveur ne répond pas.")
                compose.onNodeWithContentDescription("Ajouter Second").assertIsNotEnabled()
                compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
                compose.waitUntil(15000) {
                    compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
                }
                assertEquals(
                    listOf("First", "First"),
                    fixture.bodies("POST /mcps").map { it["name"]!!.jsonPrimitive.content },
                )
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun aPartialImportCanRetryAnotherStanzaForTheSameCommand() =
        journey("mcps", mcps = listOf(files), prepare = { failCreate.add("Shared Second") }) {
            fixture,
            _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"shared-first":{"command":"printf","args":["shared"],"env":{"FIRST":"a"}},"shared-second":{"command":"printf","args":["shared"],"env":{"SECOND":"b"}}}}"""
                )
            compose.onNodeWithText("Ajouter 2 MCP").performEnabledClick()
            waitForText("Le serveur ne répond pas.")
            compose.onNodeWithContentDescription("Ajouter Shared First").assertIsNotEnabled()
            compose.onNodeWithContentDescription("Ajouter Shared Second").assertIsOn()
            compose.onNodeWithText("Ajouter le MCP").performEnabledClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            assertEquals(
                setOf("Fichiers", "Shared First", "Shared Second"),
                fixture.mcps.map { it.name }.toSet(),
            )
        }

    @Test
    fun anAddDraftRequiresReentryOfSecretsLostWithTheProcess() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("printf secret-fixture")
            click("Ajouter une variable")
            compose
                .onNodeWithText("Nom de la variable 1")
                .performScrollTo()
                .performTextInput("TOKEN")
            compose
                .onNodeWithText("Valeur de TOKEN")
                .performScrollTo()
                .performTextInput("fixture-value")
            compose.onNodeWithText("Ajouter et tester").assertIsEnabled()

            restartProcess()
            waitForText("Valeur de TOKEN · stockée chiffrée")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()

            compose
                .onNodeWithTag("mcp-paste")
                .performScrollTo()
                .performTextReplacement("https://oauth.example.com/mcp")
            click("OAuth")
            compose
                .onNodeWithText("Client OAuth et scopes", substring = true)
                .performScrollTo()
                .performEnabledClick()
            compose
                .onNodeWithText("Identifiant du client (facultatif)")
                .performScrollTo()
                .performTextInput("registered-client")
            compose
                .onNodeWithText("Secret du client (facultatif)")
                .performScrollTo()
                .performTextInput("fixture-secret")
            restartProcess()
            waitForText("Secret du client à ressaisir")
            compose.onNodeWithText("Ajouter et se connecter").assertIsNotEnabled()
            assertTrue(fixture.bodies("POST /mcps").isEmpty())
        }

    @Test
    fun aUrlReplacedBeforeItsProbeIsNeverProbed() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.mainClock.autoAdvance = false
            try {
                // Within the debounce, the URL becomes a command: the URL is not probed.
                compose.onNodeWithTag("mcp-paste").performTextInput("https://old.example.com/mcp")
                compose.mainClock.advanceTimeBy(100)
                compose.onNodeWithTag("mcp-paste").performTextClearance()
                compose.onNodeWithTag("mcp-paste").performTextInput("npx -y @playwright/mcp@latest")
                compose.mainClock.advanceTimeBy(2_000)
            } finally {
                compose.mainClock.autoAdvance = true
            }
            waitForText("Commande · s’exécute dans la VM de l’agent")
            assertTrue(fixture.bodies("POST /mcps/probe").isEmpty())
        }

    @Test
    fun typedSecretsSurviveARotationButNotTheProcess() {
        val tool =
            Mcp(
                signedIn = false,
                id = "00000000-0000-4000-8000-00000000b006",
                checkedAt = null,
                name = "Mon outil",
                transport = "stdio",
                command = "node",
                envKeys = listOf("TOKEN"),
                enabled = true,
                state = "connected",
                enabledTools = null,
            )
        journey("mcps/${tool.id}?section=Server&oauth=", mcps = listOf(tool)) { fixture, _ ->
            waitForText("Valeur (vide = conserver)")
            compose
                .onNodeWithText("Valeur (vide = conserver)")
                .performScrollTo()
                .performTextInput("kept-secret")
            click("Ajouter une variable")
            compose.onNodeWithText("Nom de la variable 2").performScrollTo().performTextInput("NEW")
            compose.onNodeWithText("Valeur").performScrollTo().performTextInput("new-value")

            rotate()
            waitForTag("mcp-save-bar")
            compose.onNodeWithText("Enregistrer").assertIsEnabled().performClick()
            waitForWrite(fixture, "PUT /mcps/${tool.id}")
            assertEquals(
                buildJsonObject {
                    put("TOKEN", "kept-secret")
                    put("NEW", "new-value")
                },
                fixture.bodies("PUT /mcps/${tool.id}").single()["connection"]!!.jsonObject["env"],
            )
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy &&
                    compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty()
            }

            // After process death, a new variable comes back without its value: it must be typed
            // again instead of being saved empty.
            click("Ajouter une variable")
            compose
                .onAllNodesWithText("Nom de la variable", substring = true)
                .onLast()
                .performScrollTo()
                .performTextInput("OTHER")
            compose.onNodeWithText("Valeur").performScrollTo().performTextInput("other-value")
            restartProcess()
            waitForText("À renseigner : OTHER")
            compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
            assertEquals(1, fixture.bodies("PUT /mcps/${tool.id}").size)
        }
    }

    @Test
    fun theAddSheetKeepsItsChoicesAndSecretsAcrossARotation() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("https://api.example.com/mcp")
            waitForText("Jeton d’API")
            click("Jeton d’API")
            compose
                .onNode(hasText("Jeton d’API") and hasSetTextAction())
                .performScrollTo()
                .performTextInput("tok-secret")
            compose.onNodeWithText("Nom").performTextReplacement("Mon API")

            rotate()
            waitForTag("mcp-add-sheet")
            compose.onNodeWithText("Mon API").assertExists()
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals("Mon API", created["name"]?.jsonPrimitive?.content)
            assertEquals("bearer", created["auth"]?.jsonPrimitive?.content)
            assertEquals("tok-secret", created["token"]?.jsonPrimitive?.content)
        }

    @Test
    fun anImportKeepsItsSelectionAndNamesAfterTheProcessIsKilled() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"playwright":{"command":"npx","args":["-y","@playwright/mcp@latest"]},""" +
                        """"time":{"command":"uvx","args":["mcp-server-time"]}}}"""
                )
            waitForText("Ajouter 2 MCP")
            compose
                .onNodeWithContentDescription("Ajouter Time")
                .performScrollTo()
                .performEnabledClick()
            compose
                .onNodeWithText("Nom de playwright")
                .performScrollTo()
                .performTextReplacement("PW")

            restartProcess()
            waitForTag("mcp-add-sheet")
            compose.onNodeWithText("Ajouter le MCP").assertIsEnabled().performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            assertEquals(
                listOf("PW"),
                fixture.bodies("POST /mcps").map { it["name"]!!.jsonPrimitive.content },
            )
        }

    @Test
    fun aProbeStartedLaterBlocksAnImportAgainForItsOwnWindow() {
        val url = "http://192.168.1.50/mcp"
        val release = java.util.concurrent.CountDownLatch(1)
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            try {
                waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
                compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
                waitForTag("mcp-paste")
                compose
                    .onNodeWithTag("mcp-paste")
                    .performTextInput("""{"mcpServers":{"nas":{"url":"$url"}}}""")
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    fixture.bodies("POST /mcps/probe").size == 1
                }
                waitForText("Réseau privé")
                compose.onNodeWithText("Prêt").assertDoesNotExist()
                // Well past the window of the paste.
                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 1_000)

                // Allowing private access starts a new probe: adding waits for it again.
                fixture.heldProbes[url] = release
                compose
                    .onNodeWithContentDescription("Autoriser le réseau privé pour Nas")
                    .performScrollTo()
                    .performEnabledClick()
                compose.waitUntil(15000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    fixture.bodies("POST /mcps/probe").size == 2
                }
                compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
                compose.mainClock.advanceTimeBy(SLOW_PROBE_MS + 100)
                waitForText(
                    "Certains serveurs répondent lentement : ils sont ajoutés sans connexion détectée."
                )
                compose.onNodeWithText("Ajouter le MCP").assertIsEnabled()
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun aCreatedConnectionIsNeverOfferedAgainWhenTheListFailsToRefresh() =
        journey("mcps", mcps = listOf(files), prepare = { failListAfterCreate = true }) {
            fixture,
            opened ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("npx -y @playwright/mcp@latest")
            waitForText("Ajouter et tester")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()

            // The sheet closes on the created connection even though the list could not load.
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-add-sheet").fetchSemanticsNodes().isEmpty()
            }
            assertEquals("mcps/00000000-0000-4000-8000-0000000c0001?section=&oauth=", opened.last())
            assertEquals(1, fixture.bodies("POST /mcps").size)
            waitForTag("mcp-page")
            waitForText("Playwright")
            fixture.failList = false
        }

    @Test
    fun changingTheEndpointSaysWhichSavedCredentialsGo() =
        journey("mcps/00000000-0000-4000-8000-00000000b002?section=Server&oauth=") { _, _ ->
            waitForText("Adresse du serveur")
            compose.onNodeWithTag("mcp-endpoint-notice").assertDoesNotExist()
            compose
                .onNodeWithText("Adresse du serveur")
                .performTextReplacement("https://docs.example.org/mcp")
            val notice =
                "Cette modification retire le jeton enregistré : saisissez-le à nouveau avant d’enregistrer."
            waitForText(notice)

            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithTag("mcp-section-SignIn").performScrollTo().performClick()
            waitForText(notice)
            // The saved token goes: nothing typed is « kept ».
            compose.onNodeWithText("Nouveau jeton (vide = conserver)").assertDoesNotExist()
            compose.onNode(hasText("Jeton d’API") and hasSetTextAction()).assertExists()
        }

    @Test
    fun onlyTheSameCommandKeepsTypedAndAddedVariables() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput("TOKEN=<t> npx -y pkg")
            waitForText("Valeur de TOKEN · stockée chiffrée")
            compose
                .onNodeWithText("Valeur de TOKEN · stockée chiffrée")
                .performScrollTo()
                .performTextInput("secret")
            click("Ajouter une variable")
            compose
                .onNodeWithText("Nom de la variable 2")
                .performScrollTo()
                .performTextInput("EXTRA")
            compose.onNodeWithText("Valeur de EXTRA").performScrollTo().performTextInput("x")

            // A temporary syntax error, then the same command written differently.
            compose.onNodeWithTag("mcp-paste").performTextReplacement("TOKEN=<t> npx -y 'pkg")
            waitForText("Complétez le texte entre guillemets ou échappé dans la commande.")
            compose.onNodeWithTag("mcp-paste").performTextReplacement("TOKEN=<t>  npx -y 'pkg'")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }

            // One more argument makes it another command: both values are asked again.
            compose.onNodeWithTag("mcp-paste").performTextReplacement("TOKEN=<t> npx -y pkg --flag")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and !isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithText("Valeur de TOKEN · stockée chiffrée")
                .performScrollTo()
                .performTextInput("new-secret")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            compose
                .onNodeWithText("Valeur de EXTRA · stockée chiffrée")
                .performScrollTo()
                .performTextInput("new-x")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals(
                listOf("-y", "pkg", "--flag"),
                created["args"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertEquals(
                buildJsonObject {
                    put("TOKEN", "new-secret")
                    put("EXTRA", "new-x")
                },
                created["env"],
            )
        }

    @Test
    fun replacingTheCommandDoesNotCarryThePreviousPlaceholderValue() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextInput("SERVICE_KEY=<TOKEN> node first.js")
            val tokenLabel = "Valeur de SERVICE_KEY · stockée chiffrée"
            waitForText(tokenLabel)
            compose.onNodeWithText(tokenLabel).performScrollTo().performTextInput("old-fixture")
            compose.onNodeWithText("Ajouter et tester").assertIsEnabled()

            paste.performTextReplacement(
                "SERVICE_KEY=<TOKEN> PYTHONPATH=/opt/provider-a python -u second.py --mode fast"
            )
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and !isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText(tokenLabel).performScrollTo().performTextInput("new-fixture")
            paste.performTextReplacement(
                "SERVICE_KEY=<TOKEN> PYTHONPATH=/opt/provider-a python -u second.py --mode slow"
            )
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and !isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText(tokenLabel).performScrollTo().performTextInput("slow-fixture")
            compose.onNodeWithText("Ajouter et tester").assertIsEnabled()
            paste.performTextReplacement(
                "SERVICE_KEY=<OTHER_TOKEN> PYTHONPATH=/opt/provider-a python -u second.py --mode slow"
            )
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and !isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithText(tokenLabel)
                .performScrollTo()
                .performTextInput("requested-fixture")
            compose
                .onNodeWithText("Valeur de PYTHONPATH")
                .performScrollTo()
                .performTextReplacement("/opt/provider-b")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            click("Retirer PYTHONPATH")
            compose
                .onNodeWithText(tokenLabel)
                .performScrollTo()
                .performTextInput("default-lookup-fixture")
            paste.performTextReplacement(
                "SERVICE_KEY=<OTHER_TOKEN> PYTHONPATH=/opt/provider-a python -u second.py --mode final"
            )
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            compose
                .onNodeWithText("Valeur de PYTHONPATH")
                .performScrollTo()
                .performTextReplacement("/opt/provider-b")
            compose.onNodeWithText(tokenLabel).performScrollTo().performTextInput("final-fixture")
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals(JsonPrimitive("python"), created["command"])
            assertEquals(
                listOf("-u", "second.py", "--mode", "final"),
                created["args"]?.jsonArray?.map { it.jsonPrimitive.content },
            )
            assertEquals(
                buildJsonObject {
                    put("SERVICE_KEY", "final-fixture")
                    put("PYTHONPATH", "/opt/provider-b")
                },
                created["env"],
            )
        }

    @Test
    fun anEmptyAssignmentAndARequiredPlaceholderHaveDifferentValidation() =
        journey("mcps", mcps = listOf(files)) { _, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            val add = compose.onNodeWithText("Ajouter et tester")
            paste.performTextInput("SERVICE_KEY= node script.js")
            waitForText("Valeur de SERVICE_KEY")
            add.assertIsEnabled()
            compose.onNodeWithText("Nom de la variable 1").assertIsEnabled()
            compose.onNodeWithText("Retirer SERVICE_KEY").assertIsEnabled()

            paste.performTextReplacement("SERVICE_KEY=<TOKEN> node script.js")
            waitForText("Valeur de SERVICE_KEY · stockée chiffrée")
            add.assertIsNotEnabled()
            compose.onNodeWithText("Nom de la variable 1").assertIsNotEnabled()
            compose.onNodeWithText("Retirer SERVICE_KEY").assertIsNotEnabled()
            paste.performTextReplacement("SERVICE_KEY= node script.js")
            waitForText("Valeur de SERVICE_KEY")
            add.assertIsEnabled()
        }

    @Test
    fun changingAnImportedPrivateIndexRequiresItsPasswordAgain() =
        journey("mcps", mcps = listOf(files)) { _, _ ->
            waitForTag("mcp-${files.id}")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"registry-client":{"command":"uvx","args":["vendor-mcp"],"env":{"UV_INDEX":"<INDEX>","UV_INDEX_PRIVATE_PASSWORD":"<PASSWORD>"}}}}"""
                )
            val index = compose.onNodeWithText("UV_INDEX pour Registry Client")
            val password = compose.onNodeWithText("UV_INDEX_PRIVATE_PASSWORD pour Registry Client")
            val add = compose.onNodeWithText("Ajouter le MCP")
            password.performScrollTo().performTextInput("initial-")
            password.performTextInput("password-fixture")
            index.performScrollTo().performTextInput("private=https://")
            index.performTextInput("a.example.test/simple")
            add.assertIsEnabled()
            // End the index field's initial entry before replacing its value.
            password
                .performScrollTo()
                .assertIsDisplayed()
                .assertIsEnabled()
                .performSemanticsAction(SemanticsActions.RequestFocus)
                .assertIsFocused()
            index.performScrollTo().performTextReplacement("private=https://b.example.test/simple")
            add.assertIsNotEnabled()
            password.performScrollTo().performTextInput("new-")
            password.performTextInput("password-fixture")
            add.assertIsEnabled()
        }

    @Test
    fun theAgentsSectionListsWhoReachesTheConnectionAndLinksToTheirAccess() =
        journey("mcps/00000000-0000-4000-8000-00000000b004?section=Agents&oauth=") { fixture, opened
            ->
            waitForTag("mcp-agent-$writer")
            compose.onNodeWithText("Toujours").assertExists()
            compose
                .onNodeWithText("Toutes les connexions et tous les outils activés")
                .assertExists()
            compose.onNodeWithText("2 sur 3 outils").assertExists()
            compose.onNodeWithText("Les 3 outils activés").assertExists()
            compose.onNodeWithContentDescription("Modifier l’accès de Rédactrice").performClick()
            assertEquals("agents/$writer?section=Mcp", opened.last())

            compose.onNodeWithContentDescription("Retour").performClick()
            fixture.updatedAgents = agents.filterNot { it.id == writer }
            compose.onNodeWithTag("mcp-tile-agents").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("mcp-agent-$writer").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithTag("mcp-agent-$researcher").assertExists()
        }

    @Test
    fun credentialsAreRemovedFromTheMenuAfterConfirmation() =
        journey("mcps/00000000-0000-4000-8000-00000000b002?section=&oauth=") { fixture, _ ->
            waitForTag("mcp-page")
            compose.onNodeWithTag("mcp-state").assertExists()
            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNodeWithText("Retirer les identifiants").performClick()
            waitForText("Retirer les identifiants ?")
            compose.onNodeWithText("Confirmer").performClick()
            waitForWrite(fixture, "POST /mcps/00000000-0000-4000-8000-00000000b002/disconnect")
        }

    @Test
    fun editingACommandPreservesMultilineAndBlankArgumentsAndSecrets() {
        val tool =
            Mcp(
                signedIn = false,
                id = "00000000-0000-4000-8000-00000000b006",
                checkedAt = null,
                name = "Mon outil",
                transport = "stdio",
                command = "node",
                args = listOf("-e", "const value = 1;\nconsole.log(value);", ""),
                envKeys = listOf("TOKEN"),
                enabled = true,
                state = "connected",
                enabledTools = listOf("read"),
            )
        journey(
            "mcps/00000000-0000-4000-8000-00000000b006?section=Server&oauth=",
            mcps = listOf(tool),
        ) { fixture, _ ->
            waitForText("Nom")
            compose.onNodeWithText("Nom").performTextReplacement("Outil renommé")
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/00000000-0000-4000-8000-00000000b006")
            val command = fixture.bodies("PUT /mcps/00000000-0000-4000-8000-00000000b006").single()
            assertEquals(0L, command["revision"]?.jsonPrimitive?.long)
            val payload = command["connection"]!!.jsonObject
            assertEquals("Outil renommé", payload["name"]?.jsonPrimitive?.content)
            assertEquals(wireJson.encodeToJsonElement(tool.args), payload["args"])
            assertEquals(wireJson.encodeToJsonElement(tool.enabledTools), payload["enabledTools"])
            assertFalse(payload.containsKey("env"))
            assertEquals(JsonArray(emptyList()), payload["removeEnv"])
            assertFalse(payload.containsKey("token"))
            assertFalse(payload.containsKey("clientSecret"))
            // A connected command is never run implicitly after saving.
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy &&
                    compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty()
            }
            assertFalse(
                fixture.writes.any { it.first.startsWith("POST /mcps/${tool.id}/test-at-revision") }
            )

            // Switching it to a URL says the saved variables go.
            compose.onNodeWithText("URL distante").performScrollTo().performClick()
            waitForText(
                "Passer à une URL distante retire les variables d’environnement enregistrées."
            )
        }
    }

    @Test
    fun deletingAConnectionRefreshesAffectedAgentGrants() {
        val revised = agent(writer, "Rédactrice", emptyList()).copy(revision = "after-removal")
        journey(
            "mcps/${files.id}?section=&oauth=",
            mcps = listOf(files),
            prepare = { agentsAfterDelete = agents.map { if (it.id == writer) revised else it } },
        ) { _, _ ->
            waitForTag("mcp-page")
            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNodeWithText("Supprimer le MCP").performClick()
            waitForText("Supprimer ${files.name} ?")
            compose.onNodeWithText("Confirmer").performClick()
            waitForTag("connections")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                model.state.value.agents.firstOrNull { it.id == writer }?.revision ==
                    "after-removal"
            }
            assertEquals(
                emptyList<String>(),
                model.state.value.agents.single { it.id == writer }.access.mcps,
            )
        }
    }

    @Test
    fun aDeletedConnectionReturnsToTheListAfterRotationEvenWhenRefreshingFails() {
        val release = java.util.concurrent.CountDownLatch(1)
        journey(
            "mcps/${files.id}?section=&oauth=",
            mcps = listOf(files),
            prepare = {
                failListAfterDelete = true
                holdDelete = release
            },
        ) { fixture, _ ->
            try {
                waitForTag("mcp-page")
                compose.onNodeWithContentDescription("Plus d’actions").performClick()
                compose.onNodeWithText("Supprimer le MCP").performClick()
                waitForText("Supprimer ${files.name} ?")
                compose.onNodeWithText("Confirmer").performClick()
                waitForWrite(fixture, "DELETE /mcps/${files.id}")
                rotate()
                release.countDown()
                waitForTag("connections")
                compose.onNodeWithTag("mcp-${files.id}").assertDoesNotExist()
                assertTrue(fixture.mcps.isEmpty())
                assertEquals("MCP supprimé", model.state.value.notice)
            } finally {
                release.countDown()
            }
        }
    }

    @Test
    fun aFailedAutomaticTestStillReportsTheSavedSettingsAndTheTestError() =
        journey(
            "mcps/${files.id}?section=Server&oauth=",
            mcps = listOf(files),
            prepare = { revisionTestConflict = true },
        ) { fixture, _ ->
            waitForText("Nom")
            val name = "a".repeat(99) + "😀"
            compose.onNodeWithText("Nom").performTextReplacement(name)
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "POST /mcps/${files.id}/test-at-revision")
            waitForModel {
                model.state.value.error == "Ce MCP a changé avant le test."
            }
            assertEquals(name, fixture.mcps.single().name)
            assertEquals("MCP enregistré", model.state.value.notice)
            compose.onNodeWithTag("mcp-save-bar").assertDoesNotExist()
        }

    @Test
    fun savingAnEndpointChangeOnConnectedOAuthDoesNotRetestWithoutSignIn() {
        val oauthConnected =
            linear.copy(
                state = "connected",
                signedIn = true,
                allowPrivateNetwork = true,
            )
        journey(
            "mcps/${oauthConnected.id}?section=Server&oauth=",
            mcps = listOf(oauthConnected),
        ) { fixture, _ ->
            waitForText("Adresse du serveur")
            compose
                .onNodeWithText("Adresse du serveur")
                .performTextReplacement("https://mcp.linear.app/v2")
            compose.onNodeWithText("Enregistrer").performClick()
            waitForWrite(fixture, "PUT /mcps/${oauthConnected.id}")
            assertEquals(
                JsonPrimitive(false),
                fixture
                    .bodies("PUT /mcps/${oauthConnected.id}")
                    .single()["connection"]!!
                    .jsonObject["allowPrivateNetwork"],
            )
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                !model.state.value.busy &&
                    compose.onAllNodesWithTag("mcp-save-bar").fetchSemanticsNodes().isEmpty()
            }
            assertFalse(
                fixture.writes.any {
                    it.first.startsWith("POST /mcps/${oauthConnected.id}/test-at-revision")
                }
            )
        }
    }

    @Test
    fun rotationPreservesPrivateDnsGrantAndEditedCommandVariables() {
        val privateDnsUrl = "https://internal.company.example/mcp"
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes[privateDnsUrl] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Private network access is disabled for this connection.",
                        name = "",
                        privateNetwork = true,
                        reachable = false,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose.onNodeWithTag("mcp-paste").performTextInput(privateDnsUrl)
            waitForText("Autoriser le réseau privé")
            fixture.probes[privateDnsUrl] =
                ProbeMcpOutput(
                    auth = "none",
                    error = "",
                    name = "Internal",
                    privateNetwork = true,
                    reachable = true,
                    toolCount = 2,
                )
            click("Autoriser le réseau privé")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.bodies("POST /mcps/probe").any {
                    it["allowPrivateNetwork"]?.jsonPrimitive?.boolean == true
                }
            }

            // A configuration change keeps the private-DNS grant instead of clearing allowPrivate.
            rotate()
            waitForTag("mcp-add-sheet")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }

            // Pasting a command with an inline variable, editing it, and rotating keeps the edit.
            compose.onNodeWithTag("mcp-paste").performTextReplacement("API_KEY=initial npx pkg")
            waitForText("Valeur de API_KEY")
            compose
                .onNodeWithText("Valeur de API_KEY")
                .performScrollTo()
                .performTextReplacement("edited-secret")
            rotate()
            waitForTag("mcp-add-sheet")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Ajouter et tester") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Ajouter et tester").performEnabledClick()
            waitForWrite(fixture, "POST /mcps")
            val created = fixture.bodies("POST /mcps").single()
            assertEquals(
                "edited-secret",
                created["env"]!!.jsonObject["API_KEY"]!!.jsonPrimitive.content,
            )
        }
    }

    @Test
    fun configImportShowsAccurateStatusForFailedProbesAndTokenBearingOAuthServers() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes["https://token-oauth.example/mcp"] =
                    ProbeMcpOutput(
                        auth = "oauth",
                        error = "",
                        name = "TokenOAuth",
                        privateNetwork = false,
                        reachable = true,
                        toolCount = null,
                    )
                probes["https://offline.example/mcp"] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Le serveur distant est hors ligne.",
                        name = "",
                        privateNetwork = false,
                        reachable = false,
                        toolCount = null,
                    )
            },
        ) { _, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"mcpServers":{"bearer":{"url":"https://token-oauth.example/mcp","headers":{"Authorization":"Bearer real-secret"}},"offline":{"url":"https://offline.example/mcp"}}}"""
                )
            waitForText("Injoignable")
            waitForText("Le serveur distant est hors ligne.")
            waitForText("Prêt")
            compose.onNodeWithText("Connexion après").assertDoesNotExist()
        }

    @Test
    fun anOffConnectionCanCancelPendingOAuth() =
        journey(
            "mcps/${linear.id}?section=&oauth=",
            mcps = listOf(linear.copy(enabled = false, state = "needs-auth")),
        ) { fixture, _ ->
            waitForText("Annuler la connexion")
            compose.onNodeWithText("Annuler la connexion").performScrollTo().performClick()
            waitForWrite(fixture, "POST /mcps/${linear.id}/cancel")
        }

    @Test
    fun marksUnresolvedConfigurationValuesBeforeProbingOrAdding() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val placeholder = "${'$'}{input:mcpToken}"
            compose
                .onNodeWithTag("mcp-paste")
                .performTextInput(
                    """{"servers":{"local-tools":{"command":"node","args":["server.js","--token","<your-token>"]},"remote-tools":{"url":"https://unresolved.example.test/$placeholder"}}}"""
                )
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Valeurs à remplacer").fetchSemanticsNodes().size == 2
            }
            compose.onNodeWithContentDescription("Ajouter Local Tools").assertIsNotEnabled()
            compose.onNodeWithContentDescription("Ajouter Remote Tools").assertIsNotEnabled()
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextReplacement("node server.js --token '<YOUR_TOKEN>'")
            waitForText("Remplacez les paramètres d’exemple de l’adresse ou de la commande.")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            paste.performTextReplacement("https://unresolved.example.test/$placeholder")
            compose.onNodeWithText("Ajouter et tester").assertIsNotEnabled()
            assertTrue(fixture.bodies("POST /mcps/probe").isEmpty())
            assertTrue(fixture.bodies("POST /mcps").isEmpty())
        }

    @Test
    fun aReplacementConfigRequiresItsOwnPrivateNetworkConsent() =
        journey("mcps", mcps = listOf(files)) { fixture, _ ->
            val first = "http://an.local/mcp"
            val second = "http://c0.local/mcp"
            fun config(url: String) = """{"mcpServers":{"local":{"url":"$url"}}}"""
            fun probes(url: String) =
                fixture.bodies("POST /mcps/probe").filter {
                    it["url"]?.jsonPrimitive?.content == url
                }
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")
            val paste = compose.onNodeWithTag("mcp-paste")
            paste.performTextInput(config(first))
            waitForText("Autoriser le réseau privé")
            click("Autoriser le réseau privé")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                probes(first).any { it["allowPrivateNetwork"] == JsonPrimitive(true) }
            }

            paste.performScrollTo().performTextReplacement(config(second))
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                probes(second).isNotEmpty()
            }
            assertTrue(probes(second).all { it["allowPrivateNetwork"] == JsonPrimitive(false) })
            compose.onNodeWithText(second).assertExists()
            compose.onNodeWithText("Ajouter le MCP").assertIsNotEnabled()
        }

    @Test
    fun privateNetworkGrantsResetWhenSwitchingUrlsOrLeavingConfigMode() =
        journey(
            "mcps",
            mcps = listOf(files),
            prepare = {
                probes["http://127.0.0.1:9001/mcp"] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "",
                        name = "One",
                        privateNetwork = true,
                        reachable = true,
                        toolCount = 1,
                    )
                probes["http://127.0.0.1:9001/another"] =
                    ProbeMcpOutput(
                        auth = "none",
                        error = "Private network access is disabled for this connection.",
                        name = "",
                        privateNetwork = true,
                        reachable = false,
                        toolCount = null,
                    )
            },
        ) { fixture, _ ->
            waitForTag("mcp-00000000-0000-4000-8000-00000000b004")
            compose.onNodeWithContentDescription("Ajouter un MCP").performClick()
            waitForTag("mcp-paste")

            // Changing the path on the same private origin requires another grant.
            compose.onNodeWithTag("mcp-paste").performTextInput("http://127.0.0.1:9001/mcp")
            waitForText("Autoriser le réseau privé")
            click("Autoriser le réseau privé")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.bodies("POST /mcps/probe").any {
                    it["url"]?.jsonPrimitive?.content == "http://127.0.0.1:9001/mcp" &&
                        it["allowPrivateNetwork"]?.jsonPrimitive?.boolean == true
                }
            }
            compose
                .onNodeWithTag("mcp-paste")
                .performTextReplacement("http://127.0.0.1:9001/another")
            compose.waitUntil(15000) {
                compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                fixture.bodies("POST /mcps/probe").any {
                    it["url"]?.jsonPrimitive?.content == "http://127.0.0.1:9001/another"
                }
            }
            assertTrue(
                fixture
                    .bodies("POST /mcps/probe")
                    .filter { it["url"]?.jsonPrimitive?.content == "http://127.0.0.1:9001/another" }
                    .all { it["allowPrivateNetwork"]?.jsonPrimitive?.boolean == false }
            )

            // Config mode: leaving config mode and re-pasting resets privateAllowed.
            val config = """{"mcpServers":{"local":{"url":"http://127.0.0.1:9001/mcp"}}}"""
            compose.onNodeWithTag("mcp-paste").performTextReplacement(config)
            waitForText("Réseau privé")
            compose
                .onNodeWithContentDescription("Autoriser le réseau privé pour Local")
                .performScrollTo()
                .performEnabledClick()
            waitForText("Prêt")
            compose.onNodeWithTag("mcp-paste").performTextReplacement("")
            compose.onNodeWithTag("mcp-paste").performTextReplacement(config)
            waitForText("Réseau privé")
        }

    @Test
    fun showsCimdDomainAndSeparateRedirectBeforeConsent() {
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val response =
                            when (request.path) {
                                "/api/account/session" -> beaconAccountFixture("fixture-csrf")
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/mcp/oauth/preview" ->
                                    """{"client":{"client_name":"Assistant","client_domain":"metadata.example","redirect_uri":"https://callback.example/return"},"scopes":["read"],"installations":[{"id":"fixture","name":"Maison","role":"owner","online":true}]}"""
                                else -> return MockResponse().setResponseCode(404)
                            }
                        return MockResponse().setBody(response)
                    }
                }
            val origin = server.startLoopback().toString()
            val vault =
                object : SessionVault {
                    override fun read(origin: String) = "cairn_session=fixture"

                    override fun write(origin: String, cookie: String?) = Unit
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = origin,
                )
            val store = androidx.lifecycle.ViewModelStore().apply { put("cimd", vm) }
            val authorizationUrl =
                "${origin}authorize?client_id=https%3A%2F%2Fmetadata.example%2Fclient.json&redirect_uri=https%3A%2F%2Fcallback.example%2Freturn&response_type=code&code_challenge=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code_challenge_method=S256"
            var mounted by mutableStateOf(true)
            compose.setContent {
                if (mounted) {
                    val state by vm.state.collectAsStateWithLifecycle()
                    CairnTheme { AuthorizeScreen(vm, state, sharedUrl = authorizationUrl) }
                }
            }
            try {
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("metadata.example")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("metadata.example").performScrollTo().assertIsDisplayed()
                compose
                    .onNodeWithText("https://callback.example/return")
                    .performScrollTo()
                    .assertIsDisplayed()
            } finally {
                compose.runOnIdle { mounted = false }
                compose.waitForIdle()
                store.clear()
            }
        }
    }
}

private class McpVault : SessionVault {
    private val values = mutableMapOf<String, String>()

    override fun read(origin: String) = values[origin]

    override fun write(origin: String, cookie: String?) {
        if (cookie == null) values.remove(origin) else values[origin] = cookie
    }
}
