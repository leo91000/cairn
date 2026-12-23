package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AccountsDeviceTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun claudeAccountSignsInWithAuthorizationCode() {
        MockWebServer().use { server ->
            // The server thread and the test share these.
            val signIn = AtomicReference("null")
            val accounts = AtomicReference("")
            val codes = CopyOnWriteArrayList<String>()
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val result =
                            when ("${request.method} ${request.path?.substringBefore('?')}") {
                                "GET /api/installations" -> beaconInstallationsFixture()
                                "GET /api/account/session" -> beaconAccountFixture("fixture")
                                "GET /api/installations/fixture/api/accounts" ->
                                    """{"accounts":[${accounts.get()}],"signIn":${signIn.get()}}"""
                                "POST /api/installations/fixture/api/accounts" -> {
                                    assertEquals("fixture", request.getHeader("X-CSRF-Token"))
                                    signIn.set(
                                        """{"accountId":"studio","provider":"claude","state":"pending","phase":"authorizing","url":"https://claude.ai/oauth/authorize?fixture=1","acceptsCode":true}"""
                                    )
                                    """{"kind":"signIn","signIn":${signIn.get()}}"""
                                }
                                "POST /api/installations/fixture/api/accounts/sign-in/code" -> {
                                    codes += request.body.readUtf8()
                                    signIn.set(
                                        """{"accountId":"studio","provider":"claude","state":"complete"}"""
                                    )
                                    accounts.set(
                                        """{"id":"studio","provider":"claude","name":"Studio","email":"claude@example.test","state":"ready","status":"next"}"""
                                    )
                                    """{"kind":"completed","done":true}"""
                                }
                                "GET /api/installations/fixture/api/overview" -> "{}"
                                "GET /api/installations/fixture/api/codex/models",
                                "GET /api/installations/fixture/api/claude/models" ->
                                    """{"connected":true,"models":[]}"""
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
                        return MockResponse().setBody(result)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    DeviceAccountsVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated)
                        CompositionLocalProvider(
                            LocalMcpBrowserTarget provides { error("No browser") }
                        ) {
                            ConnectionsScreen(vm, state, start = ConnectionKind.Accounts)
                        }
                }
            }
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Ajouter votre premier compte")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            // The button waits for the installation to finish loading.
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasContentDescription("Ajouter un compte") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Ajouter un compte").performClick()
            compose.onNodeWithText("Compte Claude", substring = true).performClick()
            compose.onNodeWithText("Continuer vers la connexion").performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Code d’autorisation Claude")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Code d’autorisation Claude").performTextInput("fixture-code")
            compose.onNodeWithText("Terminer la connexion").performScrollTo().performClick()
            compose.waitUntil(10000) { codes.isNotEmpty() }
            assertEquals("""{"code":"fixture-code"}""", codes.single())
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("claude@example.test", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
        }
    }

    @Test
    fun antigravityGoogleQuotaAppearsAfterAnExplicitRefresh() {
        MockWebServer().use { server ->
            val checked = AtomicBoolean(false)
            fun accounts(): String {
                val quota =
                    if (checked.get())
                        """{"windows":[{"id":"weekly-quota","label":"Weekly · Gemini Models","remainingPercent":75,"resetsAt":1894017600},{"id":"five-hour-quota","label":"5-hour window · Gemini Models","remainingPercent":100},{"id":"3p-weekly","label":"Weekly · Claude and GPT models","remainingPercent":0}]}"""
                    else "null"
                return """{"accounts":[{"id":"google","provider":"antigravity","name":"Personal Google","modelProvider":"google","state":"ready","status":"next","antigravityQuota":$quota}]}"""
            }
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val result =
                            when ("${request.method} ${request.path?.substringBefore('?')}") {
                                "GET /api/installations" -> beaconInstallationsFixture()
                                "GET /api/account/session" -> beaconAccountFixture("fixture")
                                "GET /api/installations/fixture/api/accounts" -> accounts()
                                "POST /api/installations/fixture/api/accounts/refresh" -> {
                                    val before = accounts()
                                    checked.set(true)
                                    """{"kind":"refreshed","overview":$before}"""
                                }
                                "GET /api/installations/fixture/api/overview" -> "{}"
                                "GET /api/installations/fixture/api/codex/models",
                                "GET /api/installations/fixture/api/claude/models" ->
                                    """{"connected":true,"models":[]}"""
                                "GET /api/installations/fixture/api/agents" -> """{"agents":[]}"""
                                "GET /api/installations/fixture/api/projects" ->
                                    """{"projects":[]}"""
                                "GET /api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                else -> "[]"
                            }
                        return MockResponse().setBody(result)
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    DeviceAccountsVault(),
                    beaconOrigin = "",
                )
            FixtureUi(compose).use { fixture ->
                fixture.setContent(vm) {
                    val state by vm.state.collectAsStateWithLifecycle()
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready }
                        vm.connect(server.url("/").toString())
                    }
                    CairnTheme {
                        if (state.session.authenticated)
                            CompositionLocalProvider(
                                LocalMcpBrowserTarget provides { error("No browser") }
                            ) {
                                ConnectionsScreen(vm, state, start = ConnectionKind.Accounts)
                            }
                    }
                }
                val name = "Personal Google"
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithContentDescription(name, substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertFalse(checked.get())
                compose.onNodeWithText("Vérifier l’usage").performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Gemini 5 h 100 %, 7 j 75 %", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertTrue(checked.get())
                // The row keeps to the quota runs count on; the page shows the others too.
                compose.onNodeWithText("Claude and GPT", substring = true).assertDoesNotExist()
                compose.onNodeWithContentDescription(name, substring = true).performClick()
                compose
                    .onNodeWithContentDescription(
                        "5 heures · Gemini Models : 100 %",
                        substring = true,
                    )
                    .performScrollTo()
                    .assertIsDisplayed()
                compose
                    .onNodeWithContentDescription(
                        "Semaine · Claude and GPT models : 0 %",
                        substring = true,
                    )
                    .performScrollTo()
                    .assertIsDisplayed()
                compose
                    .onNodeWithContentDescription(
                        "Semaine · Gemini Models : 75 % restants, Reprise",
                        substring = true,
                    )
                    .performScrollTo()
                    .assertIsDisplayed()
            }
        }
    }

    @Test
    fun generatedProviderSerializationPreservesTheCompleteProfile() {
        val claude = newAgent().copy(provider = "claude", model = "sonnet", reasoning = "high")
        assertEquals(claude, wireJson.decodeFromString<Agent>(wireJson.encodeToString(claude)))
    }
}

private class DeviceAccountsVault : SessionVault {
    private val values = mutableMapOf<String, String>()

    override fun read(origin: String) = values[origin]

    override fun write(origin: String, cookie: String?) {
        if (cookie == null) values.remove(origin) else values[origin] = cookie
    }
}
