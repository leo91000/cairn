package build.cairn.app.ui

import android.app.Application
import android.view.View
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.union
import androidx.compose.runtime.*
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.abs
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

/**
 * The top-level installation header, whose description names the installation then its state, e.g.
 * "Installation : Maison, En ligne · Relais".
 */
internal fun installationHeader(name: String = "", state: String = ""): SemanticsMatcher =
    hasContentDescription("Installation : $name", substring = true) and
        hasContentDescription(state, substring = true)

/** Issue #176: one header per screen, system insets applied once, and the Connexion sheet. */
abstract class UnifiedHeaderCases {
    protected open fun capture(name: String) {}

    /** Robolectric supplies the status bar and optional camera cutout here. */
    protected open fun applySystemInsets(view: View) {}

    @get:Rule val compose = createComposeRule()

    private val now = System.currentTimeMillis()
    private val chat =
        Chat(
            id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
            title = "Orchestration de la release",
            agentName = "Agent principal",
            projectName = "Cairn",
            execution =
                ConversationExecution(
                    chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    status = "succeeded",
                    startedAt = now - 60_000,
                ),
            updatedAt = now,
            provider = "claude",
        )
    private val installations =
        """[{"id":"fixture","name":"Maison","role":"owner","online":true},""" +
            """{"id":"shared","name":"Atelier partagé","role":"member","online":true}]"""

    private fun stream(state: LiveState): MockResponse {
        val frame =
            "event: batch\nid: 1\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), state, true, false))}\n\n"
        return MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(frame + ": keepalive\n\n".repeat(100000))
            .throttleBody(frame.toByteArray().size.toLong(), 1, TimeUnit.SECONDS)
    }

    private fun fixture(
        server: MockWebServer,
        chat: Chat = this.chat,
        chats: List<Chat> = listOf(chat),
        artifactCount: Int = 4,
        beforeChatResponse: () -> Unit = {},
        beforeAgentsResponse: () -> Unit = {},
    ): CairnViewModel {
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val path = request.path!!.substringBefore('?')
                    if (path == "/api/installations/fixture/api/chats/${chat.id}/stream")
                        beforeChatResponse()
                    when (path) {
                        "/api/installations/fixture/api/chats/stream" ->
                            return stream(LiveState(chats = chats))
                        "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream" ->
                            return stream(
                                LiveState(
                                    chat = chat,
                                    artifacts =
                                        (1..artifactCount).map {
                                            Deliverable(
                                                id = "a$it",
                                                chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                                                key = "a$it",
                                                name = "a$it",
                                            )
                                        },
                                )
                            )
                    }
                    if (path == "/api/installations/fixture/api/agents") beforeAgentsResponse()

                    val body =
                        when (path) {
                            "/api/installations" -> installations
                            "/api/account/session" ->
                                """{"authenticated":true,"csrf":"fixture","account":{"id":"fixture-account","email":"owner@example.test"},"installations":$installations}"""
                            "/api/installations/shared/api/usable-agents" -> """{"agentIds":[]}"""
                            "/api/installations/shared/api/agents",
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
                            "/api/installations/shared/api/projects",
                            "/api/installations/fixture/api/projects" ->
                                wireJson.encodeToString(
                                    build.cairn.contracts.ListProjectsOutput(
                                        listOf(
                                            Project("46d045dd-9bce-51e3-8a99-65aa9384efc9", "Cairn")
                                        )
                                    )
                                )
                            "/api/installations/shared/api/skills",
                            "/api/installations/fixture/api/skills" -> "[]"
                            "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                            else -> "{}"
                        }
                    return MockResponse()
                        .setHeader("Content-Type", "application/json")
                        .setBody(body)
                }
            }
        val vault =
            object : SessionVault {
                private val values = mutableMapOf<String, String>()

                override fun read(origin: String) = values[origin]

                override fun write(origin: String, cookie: String?) {
                    if (cookie == null) values.remove(origin) else values[origin] = cookie
                }
            }
        val application = ApplicationProvider.getApplicationContext<Application>()
        return CairnViewModel(application, vault, beaconOrigin = "")
    }

    /**
     * Connects from composition: blocking the test thread would stall Robolectric's main looper.
     */
    private fun setApp(
        vm: CairnViewModel,
        server: MockWebServer,
        dark: Boolean = true,
        whileConnecting: () -> Unit = {},
    ) {
        // Starting the server is network I/O, which Android forbids on the main thread.
        val origin = server.url("/").toString()
        val connected = CompletableDeferred<Unit>()
        compose.setContent {
            val local = LocalDensity.current
            val inset =
                WindowInsets.statusBars.union(WindowInsets.displayCutout).getTop(local).toFloat()
            val current = LocalView.current
            SideEffect {
                topInset = inset
                density = local.density
                view = current
            }
            LaunchedEffect(Unit) {
                vm.state.first { it.ready }
                vm.connect(origin)
                connected.complete(Unit)
            }
            CairnTheme(if (dark) "dark" else "light") { CairnApp(vm = vm) }
        }

        // Online header semantics can arrive while the initial HTTP refresh still shows the
        // global progress bar. Qualify completion before asserting the stable screen geometry.
        compose.waitUntil(30000) {
            compose.onAllNodes(isRoot()).fetchSemanticsNodes()
            if (!connected.isCompleted) whileConnecting()
            connected.isCompleted
        }
    }

    private var topInset = 0f
    private var density = 1f
    private var view: View? = null

    private fun waitText(value: String) =
        compose.waitUntil(30000) {
            compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty()
        }

    private fun waitDescription(value: String) =
        compose.waitUntil(30000) {
            compose.onAllNodesWithContentDescription(value).fetchSemanticsNodes().isNotEmpty()
        }

    /**
     * The first content sits below both the status bar and camera cutout. Applying their union
     * twice, or not at all, moves it.
     */
    private fun assertTopsUnderSystemInsets(node: SemanticsNodeInteraction) {
        compose.runOnUiThread { applySystemInsets(checkNotNull(view)) }
        compose.waitForIdle()
        assertTrue("The top system inset is $topInset px", topInset > 0f)
        val top = node.fetchSemanticsNode().boundsInRoot.top
        assertTrue("Top $top should follow the $topInset px system inset", abs(top - topInset) < 2f)
    }

    @Test
    fun aProjectChosenInTheDrawerOpensTheFilFromItsTop() {
        MockWebServer().use { server ->
            val cairn = Project("2450c72e-6174-56da-b0fc-b06868e8e8e5", "Cairn")
            val vm =
                fixture(
                    server,
                    chats =
                        (1..60).map {
                            chat.copy(id = "$it", title = "Sujet $it", projectId = cairn.id)
                        },
                )
            val origin = server.url("/").toString()
            var project by mutableStateOf<String?>(null)
            try {
                compose.setContent {
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready }
                        vm.connect(origin)
                    }
                    val state by vm.state.collectAsState()
                    CairnTheme {
                        FilScreen(
                            vm,
                            state.copy(projects = listOf(cairn)),
                            {},
                            {},
                            {},
                            project = project,
                        )
                    }
                }
                compose.openRecentFilSection()
                waitText("Sujet 1")
                val fil = compose.onNodeWithTag("fil")
                fun offset() =
                    fil.fetchSemanticsNode()
                        .config[SemanticsProperties.VerticalScrollAxisRange]
                        .value()
                fil.performScrollToIndex(25)
                compose.runOnIdle { assertTrue("The list did not scroll", offset() > 0f) }
                compose.runOnIdle { project = cairn.id }
                compose.waitForIdle()
                compose.runOnIdle { assertEquals(0f, offset(), 0f) }
            } finally {
                runCatching { vm.api.closeStreams() }
            }
        }
    }

    @Test
    fun conversationSearchFitsAboveALandscapeKeyboard() {
        MockWebServer().use { server ->
            val vm = fixture(server)
            var height by mutableStateOf(220.dp)
            compose.setContent {
                CairnTheme {
                    Box(Modifier.height(height)) {
                        ConversationList(
                            vm,
                            Workspace(),
                            listOf(chat, chat.copy(id = "other", title = "Autre sujet")),
                            null,
                            null,
                            open = {},
                            create = {},
                            navigate = {},
                        )
                    }
                }
            }
            val list = compose.onNodeWithTag("conversation-list")
            compose.onNodeWithContentDescription("Rechercher une conversation").performClick()
            // The keyboard takes its room once the field has the focus.
            height = 136.dp
            compose.onNode(hasSetTextAction()).assertIsFocused().performTextInput("release")
            list.performScrollToNode(hasText(chat.title))
            val row = compose.onNodeWithText(chat.title).assertIsDisplayed().getBoundsInRoot()
            val field = compose.onNode(hasSetTextAction()).getBoundsInRoot()
            assertTrue("The row $row stands behind the field $field", row.top >= field.bottom)
            assertTrue("The row $row leaves the drawer", row.top + 40.dp <= 136.dp)
            compose.onNodeWithText("Autre sujet").assertDoesNotExist()
        }
    }

    @Test
    fun conversationDrawerShowsTheFilOfTheChosenProject() {
        MockWebServer().use { server ->
            val vm = fixture(server)
            val events = mutableListOf<String>()
            val cairn = Project("2450c72e-6174-56da-b0fc-b06868e8e8e5", "Cairn")
            compose.setContent {
                var project by remember { mutableStateOf<String?>(null) }
                CairnTheme {
                    ConversationList(
                        vm,
                        Workspace(projects = listOf(cairn)),
                        listOf(
                            chat.copy(projectId = cairn.id),
                            chat.copy(id = "other", title = "Autre sujet", projectName = null),
                        ),
                        chat.id,
                        null,
                        open = { events += "open:$it" },
                        create = {},
                        navigate = { events += "tab:$it" },
                        project = project,
                        chooseProject = {
                            events += "project:$it"
                            project = it
                        },
                    )
                }
            }
            // The open conversation says so, and no section starts folded.
            compose
                .onNode(hasText("Vous êtes ici", substring = true) and isSelected())
                .assert(hasText(chat.title))
            compose.onNodeWithText("Autre sujet").performClick()
            compose.onNode(hasText("Tous les projets") and hasClickAction()).performClick()
            compose.waitUntil(5000) {
                compose
                    .onAllNodes(hasText("Cairn") and hasAnyAncestor(isDialog()))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNode(hasText("Cairn") and hasClickAction() and hasAnyAncestor(isDialog()))
                .performClick()
            compose.waitUntil(5000) {
                compose.onAllNodesWithText("Autre sujet").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithText(chat.title).assertExists()

            // Folding here stays here, and a search looks into folded sections.
            val saved =
                ApplicationProvider.getApplicationContext<Application>()
                    .getSharedPreferences("fil_sections", android.content.Context.MODE_PRIVATE)
            val before = saved.all.toMap()
            compose.onNodeWithTag("fil-section-recent").performClick()
            compose.onNodeWithText(chat.title).assertDoesNotExist()
            assertEquals(before, saved.all.toMap())
            compose.onNodeWithContentDescription("Rechercher une conversation").performClick()
            compose.onNode(hasSetTextAction()).performTextInput("release")
            compose.onNodeWithText(chat.title).assertExists()
            compose.onNode(hasSetTextAction()).performTextClearance()
            compose.onNodeWithTag("fil-section-recent").performClick()

            // Closing the search shows every conversation again.
            compose.onNode(hasSetTextAction()).performTextInput("introuvable")
            compose.onNodeWithText("Aucun résultat").assertIsDisplayed()
            compose.onNodeWithText("Seul le projet Cairn est affiché.").assertIsDisplayed()
            compose.onNodeWithContentDescription("Fermer la recherche").performClick()
            compose.onNodeWithText(chat.title).assertExists()
            // The tabs come back once a real keyboard has left.
            val agents = hasContentDescription("Agents") and isSelectable()
            compose.waitUntil(10000) {
                compose.onAllNodes(agents).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(agents).performClick()
            compose.runOnIdle {
                assertEquals(listOf("open:other", "project:${cairn.id}", "tab:agents"), events)
            }
        }
    }

    @Test
    fun aSearchLooksPastTheChosenSectionThenGivesItBack() {
        MockWebServer().use { server ->
            val vm = fixture(server)
            val running =
                chat.copy(
                    id = "running",
                    title = "Vérification de la release",
                    status = "running",
                    execution =
                        ConversationExecution(
                            chatId = "running",
                            status = "running",
                            startedAt = now - 60_000,
                        ),
                )
            compose.setContent {
                CairnTheme {
                    ConversationList(
                        vm,
                        Workspace(),
                        listOf(chat, running),
                        null,
                        null,
                        open = {},
                        create = {},
                        navigate = {},
                    )
                }
            }
            val recent =
                compose.onNode(
                    hasText("Récentes", substring = true) and
                        hasAnyAncestor(hasTestTag("fil-filters"))
                )
            recent.performClick().assertIsSelected()
            compose.onNodeWithText(running.title).assertDoesNotExist()
            compose.onNodeWithContentDescription("Rechercher une conversation").performClick()
            compose.onNode(hasSetTextAction()).performTextInput("vérification")
            compose.onNodeWithText(running.title).assertExists()
            compose.onNodeWithContentDescription("Fermer la recherche").performClick()
            recent.assertIsSelected()
            compose.onNodeWithText(running.title).assertDoesNotExist()
        }
    }

    @Test
    fun drawerHeaderKeepsPressesFromTheRowsBehindIt() {
        MockWebServer().use { server ->
            val vm = fixture(server)
            val opened = mutableListOf<String>()
            compose.setContent {
                CairnTheme {
                    ConversationList(
                        vm,
                        Workspace(),
                        (1..40).map { chat.copy(id = "$it", title = "Sujet $it") },
                        null,
                        null,
                        open = { opened += it },
                        create = {},
                        navigate = {},
                    )
                }
            }
            val list = compose.onNodeWithTag("conversation-list")
            list.performScrollToNode(hasText("Sujet 25"))
            val search =
                compose
                    .onNodeWithContentDescription("Rechercher une conversation")
                    .getBoundsInRoot()
            // Just left of the search button, where only the header stands before the rows.
            val x = search.left - 12.dp
            val y = (search.top + search.bottom) / 2
            fun rowBehind() =
                compose
                    .onAllNodes(hasText("Sujet", substring = true) and hasClickAction())
                    .fetchSemanticsNodes()
                    .any { row ->
                        with(compose.density) {
                            val top = row.positionInRoot.y
                            y.toPx() in top + 1..top + row.size.height - 1
                        }
                    }
            repeat(8) {
                if (!rowBehind())
                    list.performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, 20f) }
                compose.waitForIdle()
            }
            assertTrue("No row stands behind the pressed point", rowBehind())
            compose.onRoot().performTouchInput { click(Offset(x.toPx(), y.toPx())) }
            compose.runOnIdle { assertEquals(emptyList<String>(), opened) }
        }
    }

    @Test
    fun panelDoesNotGuessTheAgentOrReportReadyBeforeTheFirstSnapshot() {
        MockWebServer().use { server ->
            val release = CountDownLatch(1)
            val vm = fixture(server, beforeChatResponse = { release.await(30, TimeUnit.SECONDS) })
            try {
                setApp(vm, server)
                compose.openRecentFilSection()
                waitText(chat.title)
                compose.onNodeWithText(chat.title).performClick()
                waitDescription("Panneau de la conversation")
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                waitText("Chargement de la conversation…")
                compose.onNodeWithText("Prêt · Agent principal · Cairn").assertDoesNotExist()
                release.countDown()
                waitText("Prêt · Agent principal · Cairn")
            } finally {
                release.countDown()
                runCatching { vm.api.closeStreams() }
            }
        }
    }

    @Test
    fun diskWaitLeavesTheTitleTouchable() {
        compose.setContent {
            CairnTheme {
                ConversationHeader(
                    chat.title,
                    "Cairn",
                    null,
                    choose = {},
                    diskWait = build.cairn.contracts.DiskWait(false, "Titan", "2.15"),
                ) {
                    PanelAction("Designer", "designer", working = true) {}
                }
            }
        }
        compose.onNodeWithText(chat.title, useUnmergedTree = true).performTouchInput {
            click(center)
        }
        compose.onNodeWithText("Changer de conversation").assertIsDisplayed()
        compose.onNodeWithText("Il manque 2,15 Go").assertDoesNotExist()
    }

    @Test fun diskAdmissionShowsJustTheNodeAndShortfall() = diskAdmission(checking = false)

    @Test fun diskMeasurementShowsAShortStatus() = diskAdmission(checking = true)

    private fun diskAdmission(checking: Boolean) {
        MockWebServer().use { server ->
            val message =
                ChatMessage(
                    id = "request",
                    chatId = chat.id,
                    text = "Peux-tu préparer la prochaine version et lancer les tests ?",
                    createdAt = now,
                    status = "sending",
                )
            val waiting =
                chat.copy(
                    title = "Préparer la prochaine version",
                    messages = listOf(message),
                    execution =
                        chat.execution!!.copy(
                            status = "queued",
                            accountWaitReason = "Waiting for capacity.",
                            chatExecution =
                                build.cairn.contracts.ChatExecution(messageId = message.id),
                            diskWait =
                                build.cairn.contracts.DiskWait(
                                    checking,
                                    "Titan",
                                    if (checking) null else "2.15",
                                ),
                        ),
                )
            val vm = fixture(server, chat = waiting, artifactCount = 0)
            try {
                setApp(vm, server, dark = checking)
                compose.openRecentFilSection()
                waitText(waiting.title)
                compose.onNodeWithText(waiting.title).performClick()
                waitDescription("Panneau de la conversation")
                val label =
                    if (checking) "Vérification du disque…" else "En attente d’espace disque"
                waitText(label)
                compose.onNodeWithText("Ajouter un message…").assertIsDisplayed()
                compose.onNodeWithText("Conversation en attente").assertDoesNotExist()
                compose.onNodeWithText("Waiting for capacity.").assertDoesNotExist()
                capture(if (checking) "disk-checking" else "disk-wait")
                compose.onNodeWithText(label, useUnmergedTree = true).performTouchInput {
                    click(center)
                }
                val inPopup = hasAnyAncestor(isPopup())
                compose.onNode(hasText("Titan") and inPopup).assertIsDisplayed()
                val amount = if (checking) "Calcul en cours…" else "Il manque 2,15 Go"
                compose.onNode(hasText(amount) and inPopup).assertIsDisplayed()
                compose.onNode(hasText(waiting.title) and inPopup).assertDoesNotExist()
                capture(if (checking) "disk-checking-details" else "disk-details")
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun longDelegatedTitleRevealsItsProjectAndOpensItsParent() {
        val title =
            "Vérifier le pic d’inscriptions sur iOS et Android après la newsletter du 10 décembre"
        val project = "Nova Analytics · Acquisition mobile et fidélisation"
        var opened = ""
        compose.setContent {
            CairnTheme {
                ConversationHeader(
                    title,
                    project,
                    null,
                    choose = {},
                    requester = ChatRequester("parent", "Bilan de la semaine"),
                    openRequester = { opened = it },
                ) {
                    PanelAction("Designer", "designer", working = false) {}
                }
            }
        }
        compose.onNodeWithTag("chat-requester").assertDoesNotExist()
        compose.onNodeWithContentDescription("Titre de la conversation : $title").performClick()
        compose.onNodeWithText("Projet · $project").assertIsDisplayed()
        compose
            .onNodeWithTag("chat-requester")
            .assertTextContains("Bilan de la semaine")
            .performClick()
        compose.runOnIdle { assertTrue(opened == "parent") }
    }

    @Test
    fun filAndConversationShowOneHeaderAndTheConnectionSheet() {
        MockWebServer().use { server ->
            val vm = fixture(server)
            try {
                setApp(vm, server)
                compose.openRecentFilSection()
                waitText(chat.title)
                capture("fil")

                // Fil: the installation replaces the wordmark, with its live route.
                compose.waitUntil(30000) {
                    compose
                        .onAllNodes(installationHeader("Maison", "En ligne · Relais"))
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Cairn").assertDoesNotExist()
                assertTopsUnderSystemInsets(compose.onNodeWithTag("fil-header"))
                compose.onNodeWithContentDescription("Rechercher").assertIsDisplayed()
                compose.onNodeWithContentDescription("Fil · Tous les projets").assertIsDisplayed()
                compose
                    .onNode(installationHeader("Maison"))
                    .assert(
                        SemanticsMatcher("chooses an installation") {
                            it.config.getOrNull(SemanticsActions.OnClick)?.label ==
                                "Choisir une installation"
                        }
                    )
                    .performClick()
                waitText("Connexion")
                compose.onNodeWithText("Propriétaire").assertExists()
                compose.onNodeWithText("Compte Cairn").assertExists()
                compose.onNodeWithText("Réglages de l’installation").assertExists()
                compose.onNodeWithText("Agent · projet").assertDoesNotExist()
                capture("fil-connection-sheet")
                compose.onNodeWithContentDescription("Fermer Connexion").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Réglages de l’installation")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }

                // Conversation: a single row right under the status bar.
                compose.onNodeWithText(chat.title).performClick()
                waitDescription("Panneau de la conversation")
                val title =
                    "Titre de la conversation : ${chat.title} · Dernier harness : Claude Code"
                waitDescription(title)
                compose
                    .onNodeWithContentDescription("Options de la conversation")
                    .assertDoesNotExist()
                capture("6cc6efab-10af-54c7-a91b-dcff664166a1")
                val header = compose.onNodeWithTag("conversation-header")
                assertTopsUnderSystemInsets(header)
                val height = header.fetchSemanticsNode().boundsInRoot.height / density
                assertTrue("Conversation chrome is $height dp", height <= 60f)
                compose.onNodeWithContentDescription(title).performClick()
                compose.onNodeWithText("Projet · Cairn").assertIsDisplayed()
                compose.onNodeWithText("Changer de conversation").assertIsDisplayed()
                compose.onNodeWithText("Changer de conversation").performClick()
                waitDescription("Nouvelle conversation")
                compose.onNode(hasText(chat.title) and hasAnyAncestor(isDialog())).performClick()
                waitDescription(title)
                // A project is not a state: only a status worth a look is read as one.
                compose
                    .onNodeWithContentDescription(
                        "Titre de la conversation : ${chat.title} · Dernier harness : Claude Code"
                    )
                    .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.StateDescription))
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                capture("conversation-drawer")
                compose
                    .onNode(hasText("Connexion") and hasText("Maison · Relais"))
                    .performScrollTo()
                    .performClick()
                waitText("Agent · projet")
                compose.onNodeWithText("Agent principal · Cairn").assertExists()
                compose.onNodeWithText("Relais").assertExists()
                capture("chat-connection-sheet")
            } finally {
                // Keeps the original failure when no installation was opened yet.
                runCatching { vm.api.closeStreams() }
            }
        }
    }

    @Test
    fun switchingFromTheConnectionSheetSelectsTheOtherInstallation() {
        MockWebServer().use { server ->
            val vm = fixture(server)
            try {
                setApp(vm, server, dark = false)
                compose.openRecentFilSection()
                waitText(chat.title)
                compose.onNode(installationHeader("Maison")).performClick()
                waitText("Réglages de l’installation")
                val picker =
                    hasContentDescription("Changer d’installation : Maison") and isEnabled()
                compose.waitUntil(30000) {
                    compose.onAllNodes(picker).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNode(picker).performClick()
                compose.onNodeWithText("Atelier partagé").performClick()
                compose.waitUntil(30000) {
                    // Reading the tree lets Robolectric run the main looper.
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    vm.state.value.installation?.id == "shared"
                }
            } finally {
                // Keeps the original failure when no installation was opened yet.
                runCatching { vm.api.closeStreams() }
            }
        }
    }

    @Test
    fun headerGeometryWaitsForInitialRefresh() {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        MockWebServer().use { server ->
            val vm =
                fixture(server) {
                    entered.countDown()
                    check(release.await(30, TimeUnit.SECONDS)) {
                        "The initial refresh response was not released"
                    }
                }

            try {
                setApp(
                    vm,
                    server,
                    whileConnecting = {
                        // Release only when setup is waiting for the connection that owns this
                        // refresh; merely finding the header must not qualify its stable geometry.
                        if (entered.count == 0L) release.countDown()
                    },
                )
                assertTrue("The initial refresh response was exercised", entered.count == 0L)

                compose.openRecentFilSection()
                waitText(chat.title)
                compose.waitUntil(30000) {
                    compose
                        .onAllNodes(installationHeader("Maison", "En ligne · Relais"))
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertTopsUnderSystemInsets(compose.onNodeWithTag("fil-header"))
                assertTrue("The initial refresh has completed", !vm.state.value.busy)
            } finally {
                release.countDown()
                runCatching { vm.api.closeStreams() }
            }
        }
    }
}
