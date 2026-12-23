package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class SettingsRevampTest {
    @get:Rule val compose = createComposeRule()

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
    fun finish() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    private fun testAgent(id: String, name: String, provider: String = "codex") =
        Agent(
            id = id,
            name = name,
            provider = provider,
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
        )

    private fun testMcp(
        id: String,
        name: String,
        enabled: Boolean = true,
        state: String = "connected",
        auth: String = "none",
        hasToken: Boolean = false,
        signedIn: Boolean = false,
    ) =
        Mcp(
            id = id,
            name = name,
            enabled = enabled,
            state = state,
            auth = auth,
            hasToken = hasToken,
            checkedAt = null,
            enabledTools = null,
            signedIn = signedIn,
            transport = "http",
            url = "https://mcp.example.test/$id",
        )

    @Test
    fun `settings search filters accent-insensitively and hides owner entries from members`() {
        val ownerPlan = filterSettingsSearch("plan", isOwner = true)
        assertTrue(
            ownerPlan.any { it.route == "settings/coding-agents" && it.title.contains("Plan") }
        )

        val memberPlan = filterSettingsSearch("plan", isOwner = false)
        assertTrue(memberPlan.isEmpty())

        val memberTheme = filterSettingsSearch("theme", isOwner = false)
        assertEquals(listOf("settings/appearance"), memberTheme.map { it.route })

        val ownerNodes = filterSettingsSearch("noeuds", isOwner = true)
        assertEquals(listOf("nodes"), ownerNodes.map { it.route })

        val memberNodes = filterSettingsSearch("noeuds", isOwner = false)
        assertTrue(memberNodes.isEmpty())

        val ownerTokens = filterSettingsSearch("jeton", isOwner = true)
        assertEquals(listOf("settings/access", "authorize"), ownerTokens.map { it.route })

        val ownerApostrophe = filterSettingsSearch("journal d'audit", isOwner = true)
        assertEquals(listOf("settings/audit"), ownerApostrophe.map { it.route })
        assertTrue(
            filterSettingsSearch("adresse web", isOwner = true).any {
                it.route == "settings/address"
            }
        )
        assertTrue(
            filterSettingsSearch("adresse web", isOwner = true, webAddress = false).isEmpty()
        )

        val ownerQuick = filterSettingsSearch("", isOwner = true)
        assertTrue(ownerQuick.isNotEmpty())
        val memberQuick = filterSettingsSearch("", isOwner = false)
        assertTrue(memberQuick.none { it.ownerOnly })
    }

    @Test
    fun `owner settings leads from the space to the installation switcher, theme, search and access`() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val preferences = Preferences(application)
        runBlocking { preferences.setTheme("system") }

        val agents = listOf(testAgent(MAIN_AGENT_ID, "Principal", "codex"))
        val projects = listOf(Project("46d045dd-9bce-51e3-8a99-65aa9384efc9", "Cairn"))
        val skills = listOf(Skill(name = "tdd", description = "TDD"))
        val mcps = listOf(testMcp("m1", "GitHub", enabled = true, state = "connected"))

        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl?.encodedPath.orEmpty()
                        val body =
                            when {
                                path == "/api/account/session" ->
                                    """{"authenticated":true,"csrf":"csrf","account":{"id":"owner-1","email":"owner@example.test"},"installations":[{"id":"home","name":"Maison","role":"owner","online":true},{"id":"studio","name":"Studio","role":"member","online":true}]}"""
                                path == "/api/installations/home/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(agents)
                                    )
                                path == "/api/installations/home/api/projects" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListProjectsOutput(projects)
                                    )
                                path == "/api/installations/home/api/skills" ->
                                    wireJson.encodeToString(skills)
                                path == "/api/installations/home/api/mcps" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListMcpsOutput(mcps)
                                    )
                                path == "/api/installations/home/api/chats/stream" ->
                                    "event: state\ndata: ${wireJson.encodeToString(LiveState(chats = emptyList()))}\n\n"
                                path == "/api/installations/home/api/accounts" ->
                                    """{"accounts":[{"id":"acc-1","provider":"codex","name":"Pro","enabled":true,"state":"ready","remainingPercent":8}],"required":[]}"""
                                path == "/api/installations/home/api/plugins" ->
                                    """{"packages":[],"capabilities":[],"connections":[]}"""
                                path == "/api/installations/home/api/settings" ->
                                    """{"publicUrl":"https://cairn.example","mcpUrl":"https://cairn.example/mcp","protocol":"2025-03-26","version":"0.84.2","commit":"abc1234","home":"/data/cairn","workspaceRoots":["/repos"],"concurrency":4}"""
                                path == "/api/installations/home/tokens" ->
                                    """[{"id":"grant-1","label":"Assistant local","clientId":"personal"}]"""
                                path == "/api/installations/home/api/audit" ->
                                    """{"entries":[{"id":1,"createdAt":1,"action":"Accès accordé","detail":"Assistant"}]}"""
                                path == "/api/installations/home/api/settings/task-storage" ->
                                    """{"maxDiskGiB":150,"revision":"rev-1"}"""
                                path == "/api/installations/home/api/settings/chat-plan" ->
                                    """{"enabled":true}"""
                                path == "/api/installations/home/api/settings/conversations" ->
                                    """{"inactivityDays":7,"nativeReserveGiB":64}"""
                                path == "/api/account/methods" -> """{"methods":[]}"""
                                path == "/api/account/options" ->
                                    """{"passkeys":false,"google":false,"github":false}"""
                                else ->
                                    return MockResponse()
                                        .setResponseCode(404)
                                        .setBody("""{"error":"Unexpected fixture path: $path"}""")
                            }
                        val contentType =
                            if (path.endsWith("/stream")) "text/event-stream"
                            else "application/json"
                        return MockResponse().setHeader("Content-Type", contentType).setBody(body)
                    }
                }
            server.start()
            val vault = MemoryVault()
            val origin = server.url("/").toString()
            vault.write(origin, "cairn_session=fixture")
            val vm = CairnViewModel(application, vault, beaconOrigin = origin)

            try {
                compose.setContent {
                    val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
                    CairnTheme(theme) { CairnApp(vm = vm) }
                }

                // Fil's account avatar shows the connection, then leads to Compte Cairn.
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("installation-header")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                assertNull(vm.state.value.error)
                compose.onNodeWithTag("installation-header").performClick()
                compose.onNodeWithText("Compte Cairn").performScrollTo().performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Recevoir un code de confirmation")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithContentDescription("Retour").performClick()

                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Espace")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                compose.onNodeWithContentDescription("Espace").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("space").fetchSemanticsNodes().isNotEmpty()
                }
                assertNull(vm.state.value.error)
                compose.onNodeWithText("Cairn").performScrollTo().assertIsDisplayed()
                compose.onNodeWithText("1 global").performScrollTo().assertIsDisplayed()
                // Shown once every read answered.
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("1 compte IA · 1 MCP")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("1 compte IA · 1 MCP").performScrollTo().assertIsDisplayed()
                // Low quota (< 10 %) is surfaced clearly in the quota grid.
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText("8 %").fetchSemanticsNodes().isNotEmpty()
                }
                compose.openSettingsFromSpace()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("settings-home").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("Changer").assertIsDisplayed()

                // Installation switcher sheet opens from its row.
                compose
                    .onNodeWithTag("settings-installation-switcher")
                    .performScrollTo()
                    .performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("connection-sheet").fetchSemanticsNodes().isNotEmpty()
                }
                compose
                    .onNodeWithContentDescription("Changer d’installation : Maison")
                    .performClick()
                compose.onNodeWithText("Studio").assertIsDisplayed()
                compose
                    .onNode(hasText("Maison") and hasContentDescription("Sélectionnée"))
                    .performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("connection-sheet").fetchSemanticsNodes().isEmpty()
                }

                // Inline Notifications switch is present and enabled; tapping the row opens the
                // dedicated Notifications screen.
                compose
                    .onNodeWithContentDescription("Notifications push")
                    .performScrollTo()
                    .assertIsEnabled()
                compose.onNodeWithText("Notifications").performScrollTo().performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Réglages Android")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithContentDescription("Retour").performClick()

                // The theme is chosen in place and persists to DataStore.
                compose.onNodeWithText("Sombre").performScrollTo().performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodes(hasText("Sombre") and isSelected())
                        .fetchSemanticsNodes()
                        .isNotEmpty() && runBlocking { preferences.theme.first() == "dark" }
                }

                // Dedicated settings search finds and navigates to Access & Assistants.
                compose.onNodeWithContentDescription("Rechercher dans les réglages").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("settings-search-input")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithTag("settings-search-input").performTextInput("jeton")
                compose.onNodeWithText("Assistants et jetons").performClick()
                // The access screen loads the audit log after the grants.
                compose.waitUntil(10000) {
                    vm.state.value.error != null ||
                        compose
                            .onAllNodesWithText("Accès accordé")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                }
                assertNull(vm.state.value.error)
                compose.onNodeWithText("Autoriser un assistant").assertIsDisplayed()
                compose.onNodeWithText("Clients et jetons d’accès").assertExists()
                compose.onNodeWithText("Assistant local").assertExists()
            } finally {
                runCatching { vm.api.closeStreams() }
                runBlocking { preferences.setTheme("system") }
            }
        }
    }

    @Test
    fun `member settings search hides owner entries, shows empty state and opens appearance sheet in place`() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val preferences = Preferences(application)
        runBlocking { preferences.setTheme("system") }

        val agents =
            listOf(
                testAgent(MAIN_AGENT_ID, "Principal", "codex"),
                testAgent("23fd6447-79ef-5b16-9e92-4e5efcc9a72d", "Designer", "claude"),
            )

        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl?.encodedPath.orEmpty()
                        val body =
                            when {
                                path == "/api/account/session" ->
                                    """{"authenticated":true,"csrf":"csrf","account":{"id":"member-1","email":"member@example.test"},"installations":[{"id":"work","name":"Bureau","role":"member","online":true}]}"""
                                path == "/api/installations/work/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(agents)
                                    )
                                path == "/api/installations/work/api/usable-agents" ->
                                    """{"agentIds":["$MAIN_AGENT_ID"]}"""
                                path == "/api/installations/work/api/projects" ->
                                    """{"projects":[]}"""
                                path == "/api/installations/work/api/skills" -> "[]"
                                path == "/api/installations/work/api/chats/stream" ->
                                    "event: state\ndata: ${wireJson.encodeToString(LiveState(chats = emptyList()))}\n\n"
                                else ->
                                    return MockResponse()
                                        .setResponseCode(404)
                                        .setBody("""{"error":"Unexpected fixture path: $path"}""")
                            }
                        val contentType =
                            if (path.endsWith("/stream")) "text/event-stream"
                            else "application/json"
                        return MockResponse().setHeader("Content-Type", contentType).setBody(body)
                    }
                }
            server.start()
            val vault = MemoryVault()
            val origin = server.url("/").toString()
            vault.write(origin, "cairn_session=fixture")
            val vm = CairnViewModel(application, vault, beaconOrigin = origin)

            try {
                compose.setContent {
                    val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
                    CairnTheme(theme) { CairnApp(vm = vm) }
                }

                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Espace")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                assertNull(vm.state.value.error)
                compose.onNodeWithContentDescription("Espace").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("space").fetchSemanticsNodes().isNotEmpty()
                }
                // What belongs to the installation stays with its owner.
                compose.onNodeWithText("Projets").assertExists()
                compose.onNodeWithText("Connexions").assertDoesNotExist()
                compose.onNodeWithText("Machines").assertDoesNotExist()
                compose.onNodeWithText("Quotas restants").assertDoesNotExist()
                compose.openSettingsFromSpace()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("settings-home").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("Membre · ", substring = true).assertIsDisplayed()
                compose.onNodeWithText("Installation").assertDoesNotExist()
                compose.onNodeWithText("Accès").assertDoesNotExist()

                compose.onNodeWithContentDescription("Rechercher dans les réglages").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("settings-search-input")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                // Owner-only query yields the empty state for a member.
                compose.onNodeWithTag("settings-search-input").performTextInput("jeton")
                compose.onNodeWithText("Aucun réglage trouvé").assertIsDisplayed()

                // Clearing and searching "theme" opens the Appearance bottom sheet in place.
                compose.onNodeWithContentDescription("Effacer la recherche").performClick()
                compose.onNodeWithTag("settings-search-input").performTextInput("theme")
                compose.onNodeWithText("Apparence").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("appearance-sheet").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("theme-option-light").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("appearance-sheet").fetchSemanticsNodes().isEmpty() &&
                        runBlocking { preferences.theme.first() == "light" }
                }
                assertNull(vm.state.value.error)
            } finally {
                runCatching { vm.api.closeStreams() }
                runBlocking { preferences.setTheme("system") }
            }
        }
    }

    @Test
    @Config(sdk = [32], qualifiers = "w412dp-h915dp-mdpi")
    fun `inline notifications switch opens notification settings on Android 12 when notifications are blocked`() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val manager = application.getSystemService(android.app.NotificationManager::class.java)
        org.robolectric.Shadows.shadowOf(manager).setNotificationsEnabled(false)

        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl?.encodedPath.orEmpty()
                        val body =
                            when {
                                path == "/api/account/session" ->
                                    """{"authenticated":true,"csrf":"csrf","account":{"id":"member-1","email":"member@example.test"},"installations":[{"id":"work","name":"Bureau","role":"member","online":true}]}"""
                                path == "/api/installations/work/api/agents" -> """{"agents":[]}"""
                                path == "/api/installations/work/api/usable-agents" ->
                                    """{"agentIds":[]}"""
                                path == "/api/installations/work/api/projects" ->
                                    """{"projects":[]}"""
                                path == "/api/installations/work/api/skills" -> "[]"
                                path == "/api/installations/work/api/chats/stream" ->
                                    "event: state\ndata: ${wireJson.encodeToString(LiveState(chats = emptyList()))}\n\n"
                                else ->
                                    return MockResponse()
                                        .setResponseCode(404)
                                        .setBody("""{"error":"Unexpected fixture path: $path"}""")
                            }
                        val contentType =
                            if (path.endsWith("/stream")) "text/event-stream"
                            else "application/json"
                        return MockResponse().setHeader("Content-Type", contentType).setBody(body)
                    }
                }
            server.start()
            val vault = MemoryVault()
            val origin = server.url("/").toString()
            vault.write(origin, "cairn_session=fixture")
            val vm = CairnViewModel(application, vault, beaconOrigin = origin)

            try {
                compose.setContent { CairnTheme("dark") { CairnApp(vm = vm) } }
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Espace")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                assertNull(vm.state.value.error)
                compose.onNodeWithContentDescription("Espace").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("space").fetchSemanticsNodes().isNotEmpty()
                }
                compose.openSettingsFromSpace()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("settings-home").fetchSemanticsNodes().isNotEmpty()
                }
                compose
                    .onNodeWithContentDescription("Notifications push")
                    .performScrollTo()
                    .performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Réglages Android")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertNull(vm.state.value.error)
            } finally {
                runCatching { vm.api.closeStreams() }
            }
        }
    }
}
