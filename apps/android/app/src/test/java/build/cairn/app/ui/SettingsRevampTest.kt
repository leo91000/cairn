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
import kotlinx.serialization.json.JsonObject
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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

    @Test
    fun `settings search filters accent-insensitively and hides owner entries from members`() {
        val ownerPlan = filterSettingsSearch("plan", isOwner = true)
        assertTrue(ownerPlan.any { it.route == "settings" && it.title.contains("Plan") })

        val memberPlan = filterSettingsSearch("plan", isOwner = false)
        assertTrue(memberPlan.isEmpty())

        val memberTheme = filterSettingsSearch("theme", isOwner = false)
        assertEquals(listOf("settings/appearance"), memberTheme.map { it.route })

        val ownerNodes = filterSettingsSearch("noeuds", isOwner = true)
        assertEquals(listOf("nodes"), ownerNodes.map { it.route })

        val memberNodes = filterSettingsSearch("noeuds", isOwner = false)
        assertTrue(memberNodes.isEmpty())

        val ownerTokens = filterSettingsSearch("jeton", isOwner = true)
        assertEquals(listOf("settings/access"), ownerTokens.map { it.route })

        val ownerQuick = filterSettingsSearch("", isOwner = true)
        assertTrue(ownerQuick.isNotEmpty())
        val memberQuick = filterSettingsSearch("", isOwner = false)
        assertTrue(memberQuick.none { it.ownerOnly })
    }

    @Test
    fun `summarizePlugins aligns pill and subtitle for requests, attention, warning and ready`() {
        fun entry(id: String, name: String) =
            PluginEntry(
                id = id,
                builtin = true,
                manifest =
                    PluginManifest(
                        name = name,
                        id = id,
                        version = "1.0.0",
                        apiVersion = 2,
                        capabilities = emptyList(),
                    ),
                status = "active",
                active = null,
                setup = null,
                versions = emptyList(),
            )

        fun connection(
            id: String,
            pluginId: String,
            name: String,
            state: String,
            enabled: Boolean = true,
            requests: Int = 0,
        ) =
            PluginConnection(
                id = id,
                pluginId = pluginId,
                name = name,
                enabled = enabled,
                settings = JsonObject(emptyMap()),
                status = PluginStatus(state = state),
                usage = PluginUsage(),
                requests = List(requests) { idx -> PluginRequest(id = "req-$idx", name = "U$idx") },
            )

        val discord = entry("discord", "Discord")
        val github = entry("github", "GitHub")
        val catalogWithRequests =
            PluginCatalog(
                packages = listOf(github, discord),
                capabilities = emptyList(),
                connections =
                    listOf(
                        connection("gh-1", "github", "Work", state = "disconnected"),
                        connection("dc-1", "discord", "Bot", state = "connected", requests = 2),
                    ),
            )
        val requestSummary = summarizePlugins(catalogWithRequests, "…")
        assertEquals("2 demandes", requestSummary.pill?.label)
        assertEquals(SettingsTone.ATTENTION, requestSummary.pill?.tone)
        assertTrue(requestSummary.subtitle.startsWith("Discord · 2 demandes"))

        val readyCatalog =
            PluginCatalog(
                packages = listOf(discord, github),
                capabilities = emptyList(),
                connections =
                    listOf(
                        connection("dc-1", "discord", "Bot", state = "connected"),
                        connection("gh-1", "github", "Work", state = "ready"),
                    ),
            )
        val readySummary = summarizePlugins(readyCatalog, "…")
        assertEquals("2 prêts", readySummary.pill?.label)
        assertEquals(SettingsTone.SUCCESS, readySummary.pill?.tone)
        assertEquals("Discord, GitHub", readySummary.subtitle)

        val pausedCatalog =
            PluginCatalog(
                packages = listOf(discord),
                capabilities = emptyList(),
                connections =
                    listOf(
                        connection(
                            "dc-1",
                            "discord",
                            "Bot",
                            state = "disconnected",
                            enabled = false,
                        )
                    ),
            )
        val pausedSummary = summarizePlugins(pausedCatalog, "…")
        assertEquals("En pause", pausedSummary.pill?.label)
        assertEquals(SettingsTone.NEUTRAL, pausedSummary.pill?.tone)
        assertEquals("Discord · En pause", pausedSummary.subtitle)

        val connectingCatalog =
            PluginCatalog(
                packages = listOf(discord, github),
                capabilities = emptyList(),
                connections = listOf(connection("dc-1", "discord", "Bot", state = "connecting")),
            )
        val connectingSummary = summarizePlugins(connectingCatalog, "…")
        assertEquals("Connexion…", connectingSummary.pill?.label)
        assertEquals("Discord · Connexion…", connectingSummary.subtitle)
    }

    @Test
    fun `owner settings shows hero installation switcher, search, appearance sheet, inline switch and no duplicate rules`() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val preferences = Preferences(application)
        runBlocking { preferences.setTheme("system") }

        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl?.encodedPath.orEmpty()
                        val body =
                            when {
                                path == "/api/account/session" ->
                                    """{"authenticated":true,"csrf":"csrf","account":{"id":"owner-1","email":"owner@example.test"},"installations":[{"id":"home","name":"Maison","role":"owner","online":true},{"id":"studio","name":"Studio","role":"member","online":true}]}"""
                                path == "/api/installations/home/api/overview" ->
                                    """{"agents":[{"id":"a1","name":"Principal","provider":"codex","description":""}],"projects":[{"id":"p1","name":"Cairn","path":"/repo"}],"skills":[{"scope":"user","name":"tdd","description":"TDD"}],"mcps":[{"id":"m1","name":"GitHub","enabled":true,"transport":"http"}]}"""
                                path == "/api/installations/home/api/chats/stream" ->
                                    """{"chats":[]}"""
                                path == "/api/installations/home/api/accounts" ->
                                    """{"accounts":[{"id":"acc-1","provider":"codex","label":"Pro","enabled":true,"state":"ready","remainingPercent":8}],"required":[]}"""
                                path == "/api/installations/home/api/plugins" ->
                                    """{"packages":[],"capabilities":[],"connections":[]}"""
                                path == "/api/installations/home/api/settings" ->
                                    """{"publicUrl":"https://cairn.example","mcpUrl":"https://cairn.example/mcp","protocol":"2025-03-26","version":"0.84.2","commit":"abc1234","home":"/data/cairn","workspaceRoots":["/repos"],"concurrency":4}"""
                                path == "/api/installations/home/api/tokens" -> "[]"
                                path == "/api/installations/home/api/audit" -> """{"entries":[]}"""
                                path == "/api/installations/home/api/settings/task-storage" ->
                                    """{"maxDiskGiB":150,"revision":"rev-1"}"""
                                path == "/api/installations/home/api/settings/chat-plan" ->
                                    """{"enabled":true}"""
                                path == "/api/installations/home/api/settings/conversations" ->
                                    """{"inactivityDays":7,"nativeStartReserve":2}"""
                                else -> "[]"
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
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

                // Tapping Fil's account avatar opens Compte Cairn directly.
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Compte et paramètres")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                compose.onNodeWithContentDescription("Compte et paramètres").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Recevoir un code de confirmation")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithContentDescription("Retour").performClick()

                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Réglages")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                compose.onNodeWithContentDescription("Réglages").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("settings-hero-card")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithTag("settings-hero-card").assertIsDisplayed()
                compose.onNodeWithText("Maison").assertIsDisplayed()
                compose.onNodeWithText("Changer").assertIsDisplayed()
                // Low quota (< 10 %) is surfaced clearly in the quota grid.
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText("8 %").fetchSemanticsNodes().isNotEmpty()
                }
                // Rules lives in the dock and must not be duplicated inside Réglages.
                assertEquals(
                    1,
                    compose.onAllNodesWithContentDescription("Règles").fetchSemanticsNodes().size,
                )
                assertFalse(compose.onAllNodesWithText("Règles").fetchSemanticsNodes().isNotEmpty())

                // Installation switcher sheet opens directly from the hero card.
                compose.onNodeWithTag("settings-installation-switcher").performClick()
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

                // Appearance sheet switches theme live and persists to DataStore.
                compose.onNodeWithText("Apparence").performScrollTo().performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("appearance-sheet").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("theme-option-dark").performClick()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithTag("appearance-sheet").fetchSemanticsNodes().isEmpty() &&
                        runBlocking { preferences.theme.first() == "dark" }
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
                compose.onNodeWithText("Accès et assistants").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Clients et jetons d’accès")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Autoriser un assistant").assertIsDisplayed()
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

        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl?.encodedPath.orEmpty()
                        val body =
                            when {
                                path == "/api/account/session" ->
                                    """{"authenticated":true,"csrf":"csrf","account":{"id":"member-1","email":"member@example.test"},"installations":[{"id":"work","name":"Bureau","role":"member","online":true}]}"""
                                path == "/api/installations/work/api/overview" ->
                                    """{"agents":[{"id":"a1","name":"Principal","provider":"codex","description":""}],"projects":[],"skills":[],"mcps":[]}"""
                                path == "/api/installations/work/api/usable-agents" ->
                                    """{"agentIds":["a1"]}"""
                                path == "/api/installations/work/api/chats/stream" ->
                                    """{"chats":[]}"""
                                else -> "[]"
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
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
                        .onAllNodesWithContentDescription("Réglages")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                compose.onNodeWithContentDescription("Réglages").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("settings-hero-card")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Membre").performScrollTo().assertIsDisplayed()
                compose.onNodeWithText("Activité").performScrollTo().assertIsDisplayed()
                compose.onNodeWithText("Installation").assertDoesNotExist()
                compose.onNodeWithText("Intégrations et infrastructure").assertDoesNotExist()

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
                                path == "/api/installations/work/api/overview" ->
                                    """{"agents":[],"projects":[],"skills":[],"mcps":[]}"""
                                path == "/api/installations/work/api/usable-agents" ->
                                    """{"agentIds":[]}"""
                                path == "/api/installations/work/api/chats/stream" ->
                                    """{"chats":[]}"""
                                else -> "[]"
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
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
                        .onAllNodesWithContentDescription("Réglages")
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
                compose.onNodeWithContentDescription("Réglages").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithTag("settings-hero-card")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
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
            } finally {
                runCatching { vm.api.closeStreams() }
            }
        }
    }
}
