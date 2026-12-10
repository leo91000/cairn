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
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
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
    fun `owner settings shows hero installation switcher, search, appearance sheet and no duplicate rules`() {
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
                                    """{"accounts":[{"id":"acc-1","provider":"codex","label":"Pro","enabled":true,"state":"ready","remainingPercent":82}],"required":[]}"""
                                path == "/api/installations/home/api/plugins/packages" ->
                                    """{"packages":[{"id":"1password","name":"1Password","kind":"credentials"}],"connections":[]}"""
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

            compose.setContent {
                val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
                CairnTheme(theme) { CairnApp(vm = vm) }
            }

            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithContentDescription("Réglages")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Réglages").performClick()
            compose.onNodeWithTag("settings-hero-card").assertIsDisplayed()
            compose.onNodeWithText("Maison").assertIsDisplayed()
            compose.onNodeWithText("Changer").assertIsDisplayed()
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
            compose.onNodeWithContentDescription("Changer d’installation : Maison").performClick()
            compose.onNodeWithText("Studio").assertIsDisplayed()
            compose
                .onNode(hasText("Maison") and hasContentDescription("Sélectionnée"))
                .performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("connection-sheet").fetchSemanticsNodes().isEmpty()
            }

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
            runBlocking { preferences.setTheme("system") }
        }
    }
}
