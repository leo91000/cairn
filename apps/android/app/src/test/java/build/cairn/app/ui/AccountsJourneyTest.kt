package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.testing.*
import build.cairn.app.data.*
import java.io.File
import java.util.UUID
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowLooper

private const val WORK_ACCOUNT_ID = "00000000-0000-4000-8000-000000000001"
private const val WORK_REVISION = "00000000-0000-4000-8000-000000000002"

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class AccountsJourneyTest {
    @get:Rule val compose = createComposeRule()

    @Before
    fun setup() {
        WorkManagerTestInitHelper.initializeTestWorkManager(
            ApplicationProvider.getApplicationContext<Application>(),
            Configuration.Builder().setExecutor(SynchronousExecutor()).build(),
        )
    }

    @After
    fun cleanup() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }

    private val work =
        """{"id":"$WORK_ACCOUNT_ID","revision":"$WORK_REVISION","provider":"codex","name":"Work","email":"work@example.test","plan":"plus","state":"ready","status":"next","stale":false,"remainingPercent":82.0,"activeChatIds":["chat-1"],"maxConcurrentRuns":4,"usage":{"checkedAt":1,"windows":[{"id":"main:primary","label":"5-hour window","usedPercent":4,"durationMins":300,"resetsAt":1893499200},{"id":"main:secondary","label":"Weekly","usedPercent":18,"durationMins":10080,"resetsAt":1894017600}],"resets":{"available":3}}}"""

    /** A server whose accounts change with each request, recording what the app sends. */
    private class Accounts {
        val requests = CopyOnWriteArrayList<Pair<String, String>>()
        @Volatile var accounts = mutableListOf<String>()
        @Volatile var signIn = "null"
    }

    private fun journey(
        server: Accounts,
        respond: (RecordedRequest, String) -> String?,
        start: ConnectionKind = ConnectionKind.Accounts,
        body: (CairnViewModel) -> Unit,
    ) {
        MockWebServer().use { mock ->
            mock.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val payload = request.body.readUtf8()
                        if (path.startsWith("/api/installations/fixture/api/accounts"))
                            server.requests += "${request.method} $path" to payload
                        val result =
                            respond(request, payload)
                                ?: when (path) {
                                    "/api/installations" -> beaconInstallationsFixture()
                                    "/api/account/session" -> beaconAccountFixture("fixture")
                                    "/api/installations/fixture/api/accounts" ->
                                        """{"accounts":[${server.accounts.joinToString(",")}],"signIn":${server.signIn}}"""
                                    "/api/installations/fixture/api/chats" ->
                                        """[{"id":"chat-1","status":"running","title":"Revue des dépendances","agentName":"Agent principal"}]"""
                                    "/api/installations/fixture/api/overview" -> "{}"
                                    "/api/installations/fixture/api/antigravity/models",
                                    "/api/installations/fixture/api/opencode/models",
                                    "/api/installations/fixture/api/codex/models",
                                    "/api/installations/fixture/api/claude/models" ->
                                        """{"connected":true,"models":[]}"""
                                    else ->
                                        if (
                                            request.requestUrl
                                                ?.encodedPath
                                                ?.endsWith("/api/projects") == true
                                        )
                                            """{"projects":[]}"""
                                        else if (
                                            request.requestUrl
                                                ?.encodedPath
                                                ?.endsWith("/api/agents") == true
                                        )
                                            """{"agents":[]}"""
                                        else if (
                                            request.requestUrl
                                                ?.encodedPath
                                                ?.endsWith("/api/mcps") == true
                                        )
                                            """{"mcps":[]}"""
                                        else "[]"
                                }
                        return MockResponse().setBody(result)
                    }
                }
            mock.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(mock.url("/").toString())
                }
                CairnTheme("light") {
                    if (state.session.authenticated)
                        CompositionLocalProvider(
                            LocalMcpBrowserTarget provides { error("No browser") }
                        ) {
                            ConnectionsScreen(vm, state, start = start)
                        }
                }
            }
            body(vm)
        }
    }

    private fun waitText(value: String) =
        compose.waitUntil(15000) {
            compose.onAllNodesWithText(value, substring = true).fetchSemanticsNodes().isNotEmpty()
        }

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
    fun `Claude signs in with the shared sheet, sending only its one-time code`() {
        val server = Accounts().apply { accounts += work }
        journey(
            server,
            { request, payload ->
                when ("${request.method} ${request.path}") {
                    "POST /api/installations/fixture/api/accounts" -> {
                        assertEquals("fixture", request.getHeader("X-CSRF-Token"))
                        server.signIn =
                            """{"accountId":"studio","provider":"claude","state":"pending","phase":"authorizing","url":"https://claude.com/oauth/authorize?fixture=1","acceptsCode":true}"""
                        server.accounts +=
                            """{"id":"studio","provider":"claude","name":"Studio","state":"pending","status":"signIn"}"""
                        """{"kind":"signIn","signIn":${server.signIn}}"""
                    }
                    "POST /api/installations/fixture/api/accounts/sign-in/code" -> {
                        server.signIn =
                            """{"accountId":"studio","provider":"claude","state":"complete","phase":"verifying"}"""
                        server.accounts[1] =
                            """{"id":"studio","provider":"claude","name":"Studio","email":"studio@example.test","plan":"max","state":"ready","status":"next","stale":false,"remainingPercent":40.0,"usage":{"checkedAt":1,"windows":[{"id":"five_hour","label":"5-hour window","usedPercent":25,"durationMins":300},{"id":"seven_day","label":"Weekly","usedPercent":60,"durationMins":10080}]}}"""
                        """{"kind":"completed","done":true}"""
                    }
                    else -> null
                }
            },
        ) {
            waitText("Work")
            // GitHub accounts are plugin instances: this view lists coding agents only.
            compose.onNodeWithText("GitHub").assertDoesNotExist()
            capture("connections-light")
            compose.onNodeWithContentDescription("Ajouter un compte").performClick()
            waitText("Ajouter un compte")
            compose.onNodeWithText("Compte Claude", substring = true).performClick()
            compose.onNodeWithText("Nom").performTextInput("Studio")
            compose.onNodeWithText("Continuer vers la connexion").performClick()
            waitText("Collez le code affiché par Anthropic")
            capture("claude-sign-in-light")
            compose.onNodeWithText("Code d’autorisation Claude").performTextInput("fixture-code")
            compose.onNodeWithText("Terminer la connexion").performScrollTo().performClick()
            compose.waitUntil(15000) {
                server.requests.any {
                    it.first == "POST /api/installations/fixture/api/accounts/sign-in/code"
                }
            }
            val added =
                wireJson
                    .parseToJsonElement(
                        server.requests
                            .first { it.first == "POST /api/installations/fixture/api/accounts" }
                            .second
                    )
                    .jsonObject
            assertEquals("claude", added["provider"]?.jsonPrimitive?.content)
            assertEquals("Studio", added["name"]?.jsonPrimitive?.content)
            assertEquals(
                """{"code":"fixture-code"}""",
                server.requests
                    .first {
                        it.first == "POST /api/installations/fixture/api/accounts/sign-in/code"
                    }
                    .second,
            )
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Collez le code affiché par Anthropic")
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            waitText("studio@example.test")
            compose.onNodeWithText("Studio", substring = true).assertExists()
        }
    }

    @Test
    fun `the account page changes parallel runs and pauses the account`() {
        val server = Accounts().apply { accounts += work }
        journey(
            server,
            { request, payload ->
                if (request.method == "PUT") {
                    assertEquals(
                        "/api/installations/fixture/api/accounts/$WORK_ACCOUNT_ID",
                        request.path,
                    )
                    val command = wireJson.parseToJsonElement(payload).jsonObject
                    val current = wireJson.parseToJsonElement(server.accounts[0]).jsonObject
                    assertEquals(current["revision"], command["revision"])
                    val update = command.getValue("settings").jsonObject
                    update["maxConcurrentRuns"]?.let {
                        server.accounts[0] =
                            server.accounts[0].replace(
                                "\"maxConcurrentRuns\":4",
                                "\"maxConcurrentRuns\":${it.jsonPrimitive.int}",
                            )
                    }
                    update["enabled"]
                        ?.takeIf { !it.jsonPrimitive.boolean }
                        ?.let {
                            server.accounts[0] =
                                server.accounts[0].replace(
                                    "\"status\":\"next\"",
                                    "\"status\":\"paused\",\"enabled\":false",
                                )
                        }
                    val updated = wireJson.parseToJsonElement(server.accounts[0]).jsonObject
                    server.accounts[0] =
                        JsonObject(
                                updated +
                                    ("revision" to JsonPrimitive(UUID.randomUUID().toString()))
                            )
                            .toString()
                    server.accounts[0]
                } else null
            },
        ) {
            waitText("Work")
            compose.onNodeWithText("82 % restants · 1 en cours", substring = true).assertExists()
            // A screen reader hears what the row shows.
            compose
                .onNodeWithTag("account-$WORK_ACCOUNT_ID")
                .assertContentDescriptionContains("82 % restants · 1 en cours", substring = true)
                .performClick()
            compose.onNodeWithTag("account-page").assertExists()
            compose
                .onNodeWithText("3 réinitialisations en réserve", substring = true)
                .assertExists()
            // The window that runs out first leads.
            val week =
                compose.onNodeWithContentDescription("Semaine : 82 % restants", substring = true)
            val hours =
                compose.onNodeWithContentDescription("5 heures : 96 % restants", substring = true)
            assertTrue(week.getUnclippedBoundsInRoot().top < hours.getUnclippedBoundsInRoot().top)
            waitText("Revue des dépendances")
            capture("account-page-light")
            compose
                .onNodeWithContentDescription("Plus d’exécutions parallèles")
                .performScrollTo()
                .performClick()
            compose.waitUntil(10000) {
                server.requests.any {
                    it.first == "PUT /api/installations/fixture/api/accounts/$WORK_ACCOUNT_ID"
                }
            }
            assertEquals(
                5,
                wireJson
                    .parseToJsonElement(
                        server.requests
                            .first {
                                it.first ==
                                    "PUT /api/installations/fixture/api/accounts/$WORK_ACCOUNT_ID"
                            }
                            .second
                    )
                    .jsonObject
                    .getValue("settings")
                    .jsonObject
                    .getValue("maxConcurrentRuns")
                    .jsonPrimitive
                    .int,
            )
            waitText("1 en cours sur 5")
            compose
                .onNodeWithText("Utiliser pour les nouvelles exécutions")
                .performScrollTo()
                .performClick()
            compose.waitUntil(10000) {
                server.requests.count {
                    it.first == "PUT /api/installations/fixture/api/accounts/$WORK_ACCOUNT_ID"
                } == 2
            }
            assertEquals(
                false,
                wireJson
                    .parseToJsonElement(
                        server.requests
                            .last {
                                it.first ==
                                    "PUT /api/installations/fixture/api/accounts/$WORK_ACCOUNT_ID"
                            }
                            .second
                    )
                    .jsonObject
                    .getValue("settings")
                    .jsonObject
                    .getValue("enabled")
                    .jsonPrimitive
                    .boolean,
            )
            waitText("En pause")
        }
    }

    @Test
    fun `the generated Claude profile survives serialization`() {
        val claude = newAgent().copy(provider = "claude", model = "sonnet", reasoning = "high")
        assertEquals(claude, wireJson.decodeFromString<Agent>(wireJson.encodeToString(claude)))
    }

    @Test
    fun `a Codex sign-in in progress reopens with its code and can be cancelled`() {
        val server =
            Accounts().apply {
                accounts += work
                signIn =
                    """{"accountId":"$WORK_ACCOUNT_ID","provider":"codex","state":"pending","phase":"authorizing","code":"ABCD-12345","url":"https://auth.openai.com/codex/device"}"""
            }
        journey(
            server,
            { request, _ ->
                if (
                    request.method == "DELETE" &&
                        request.path == "/api/installations/fixture/api/accounts/sign-in"
                ) {
                    server.signIn = "null"
                    """{"kind":"completed","done":true}"""
                } else null
            },
        ) {
            waitText("Saisissez ce code sur OpenAI")
            compose.onNodeWithContentDescription("Code de vérification ABCD-12345").assertExists()
            compose.onNodeWithText("Ouvrir la page de vérification").assertExists()
            capture("codex-sign-in-light")
            compose.onNodeWithText("Annuler la connexion").performScrollTo().performClick()
            compose.waitUntil(10000) {
                server.requests.any {
                    it.first == "DELETE /api/installations/fixture/api/accounts/sign-in"
                }
            }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Saisissez ce code sur OpenAI")
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
        }
    }

    private val elsewhere =
        """{"accountId":"$WORK_ACCOUNT_ID","provider":"codex","state":"pending","phase":"authorizing","code":"ABCD-12345","url":"https://auth.openai.com/codex/device"}"""

    /** Two more reads asked for: the answer to the first of them has been shown. */
    private fun waitForAnotherRead(server: Accounts) =
        repeat(2) {
            fun reads() = server.requests.count { it.first.startsWith("GET ") }
            val before = reads()
            compose.waitUntil(15000) {
                // Polling waits on the main looper, whose clock only moves on demand.
                ShadowLooper.idleMainLooper(500, TimeUnit.MILLISECONDS)
                reads() > before
            }
            compose.waitForIdle()
        }

    private fun waitTag(tag: String) =
        compose.waitUntil(15000) {
            compose.onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
        }

    @Test
    fun `a sign-in started elsewhere waits for the open form to close`() {
        val server = Accounts().apply { accounts += work }
        journey(server, { _, _ -> null }, start = ConnectionKind.All) {
            waitText("Work")
            val add = hasContentDescription("Ajouter une connexion") and isEnabled()
            compose.waitUntil(15000) {
                compose.onAllNodes(add).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(add).performClick()
            waitTag("add-connection")
            server.signIn = elsewhere
            waitForAnotherRead(server)
            compose.onNodeWithTag("add-connection").assertExists()
            compose.onNodeWithTag("account-sign-in").assertDoesNotExist()

            compose.onNodeWithText("Serveur MCP").performClick()
            waitTag("mcp-add-sheet")
            waitForAnotherRead(server)
            compose.onNodeWithTag("mcp-add-sheet").assertExists()
            compose.onNodeWithTag("account-sign-in").assertDoesNotExist()
            assertTrue(server.requests.none { it.first.startsWith("DELETE") })
        }
    }

    @Test
    fun `a sign-in started elsewhere shows with the accounts, not on the MCP servers`() {
        val server =
            Accounts().apply {
                accounts += work
                signIn = elsewhere
            }
        journey(server, { _, _ -> null }, start = ConnectionKind.Mcp) {
            waitForAnotherRead(server)
            compose.onNodeWithTag("account-sign-in").assertDoesNotExist()
            compose.onNodeWithText("Comptes IA").performClick()
            waitTag("account-sign-in")
            compose.onNodeWithText("ABCD-12345", substring = true).assertExists()
        }
    }

    @Test
    fun `the search opens in view wherever the page is scrolled`() {
        val server =
            Accounts().apply {
                repeat(20) {
                    accounts +=
                        """{"id":"extra-$it","provider":"codex","name":"Compte $it","state":"ready","status":"next"}"""
                }
            }
        journey(server, { _, _ -> null }, start = ConnectionKind.All) {
            waitText("Compte 19")
            compose.onNodeWithText("Compte 19").performScrollTo()
            compose.onNodeWithContentDescription("Rechercher").performClick()
            compose.onNode(hasSetTextAction()).assertIsDisplayed().assertIsFocused()
        }
    }

    @Test
    fun `a search finds nothing only once every kind was read`() {
        val server = Accounts().apply { accounts += work }
        journey(
            server,
            { request, _ ->
                "not json".takeIf { request.path!!.endsWith("/api/plugins") }
            },
            start = ConnectionKind.All,
        ) {
            waitText("Work")
            waitText("Indisponible pour l’instant.")
            compose.onNodeWithContentDescription("Rechercher").performClick()
            compose.onNode(hasSetTextAction()).assertIsFocused().performTextInput("github")
            compose.waitForIdle()
            compose.onNodeWithText("Work").assertDoesNotExist()
            compose.onNodeWithText("Aucune connexion ne correspond").assertDoesNotExist()
            compose
                .onNode(hasText("MCP") and hasAnyAncestor(hasTestTag("connection-kinds")))
                .performClick()
            waitText("Aucune connexion ne correspond")
        }
    }

    @Test
    fun `OpenCode saves a model-provider key through the shared account sheet`() {
        val server = Accounts()
        journey(
            server,
            { request, _ ->
                when ("${request.method} ${request.path}") {
                    "GET /api/installations/fixture/api/accounts/providers/opencode" ->
                        """{"kind":"available","providers":[{"id":"opencode","name":"OpenCode Zen"},{"id":"openai","name":"OpenAI"}]}"""
                    "POST /api/installations/fixture/api/accounts" -> {
                        assertEquals("fixture", request.getHeader("X-CSRF-Token"))
                        val account =
                            """{"id":"zen","provider":"opencode","name":"Zen","modelProvider":"opencode","modelProviderName":"OpenCode Zen","state":"ready","status":"next"}"""
                        server.accounts += account
                        """{"kind":"connected","account":$account}"""
                    }
                    else -> null
                }
            },
        ) {
            waitText("Ajouter votre premier compte")
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasContentDescription("Ajouter un compte") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Ajouter un compte").performClick()
            waitText("Ajouter un compte")
            compose
                .onNode(
                    hasText("OpenCode") and
                        hasClickAction() and
                        hasAnyAncestor(hasTestTag("account-sign-in"))
                )
                .performClick()
            waitText("Une clé API par fournisseur de modèles.")
            waitText("OpenCode Zen")
            compose.onNodeWithText("Nom").performTextInput("Zen")
            capture("opencode-connect-light")
            compose
                .onNode(hasText("Clé API") and hasSetTextAction())
                .performTextInput("synthetic-android-zen-key")
            compose.onNodeWithText("Enregistrer la clé API").performScrollTo().performClick()
            compose.waitUntil(15000) {
                server.requests.any { it.first == "POST /api/installations/fixture/api/accounts" }
            }
            val saved =
                wireJson
                    .parseToJsonElement(
                        server.requests
                            .first { it.first == "POST /api/installations/fixture/api/accounts" }
                            .second
                    )
                    .jsonObject
            assertEquals("opencode", saved["provider"]?.jsonPrimitive?.content)
            assertEquals("opencode", saved["modelProvider"]?.jsonPrimitive?.content)
            assertEquals("synthetic-android-zen-key", saved["apiKey"]?.jsonPrimitive?.content)
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("account-sign-in").fetchSemanticsNodes().isEmpty()
            }
            waitText("Zen")
            waitText("Usage non consulté")
            compose.onNodeWithText("Usage non consulté", substring = true).assertExists()
            capture("opencode-account-light")
        }
    }

    private fun openAntigravity() {
        waitText("Ajouter votre premier compte")
        compose.waitUntil(15000) {
            compose
                .onAllNodes(hasContentDescription("Ajouter un compte") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithContentDescription("Ajouter un compte").performClick()
        waitText("Ajouter un compte")
        compose
            .onNode(
                hasText("Antigravity") and
                    hasClickAction() and
                    hasAnyAncestor(hasTestTag("account-sign-in"))
            )
            .performClick()
        waitText("Recommandé · Google AI Studio")
        waitText("Fichier JSON, projet et région")
        waitText("Page de Google · usage personnel uniquement")
    }

    private fun openMenu() = compose.onNodeWithContentDescription("Plus d’actions").performClick()

    private fun savedAccount(server: Accounts) =
        wireJson
            .parseToJsonElement(
                server.requests
                    .first { it.first == "POST /api/installations/fixture/api/accounts" }
                    .second
            )
            .jsonObject

    @Test
    fun `Antigravity saves a Gemini API key and never checks its usage`() {
        val server = Accounts()
        journey(
            server,
            { request, _ ->
                when ("${request.method} ${request.path}") {
                    "POST /api/installations/fixture/api/accounts" -> {
                        val account =
                            """{"id":"gemini","provider":"antigravity","name":"Gemini","modelProvider":"gemini","modelProviderName":"Gemini API","state":"ready","status":"next"}"""
                        server.accounts += account
                        """{"kind":"connected","account":$account}"""
                    }
                    else -> null
                }
            },
        ) {
            openAntigravity()
            compose.onNodeWithText("Nom").performTextInput("Gemini")
            capture("antigravity-connect-light")
            compose
                .onNode(hasText("Clé API Gemini") and hasSetTextAction())
                .performTextInput("synthetic-android-gemini-key")
            compose.onNodeWithText("Enregistrer la clé API").performScrollTo().performClick()
            compose.waitUntil(15000) {
                server.requests.any { it.first == "POST /api/installations/fixture/api/accounts" }
            }
            val saved = savedAccount(server)
            assertEquals("antigravity", saved["provider"]?.jsonPrimitive?.content)
            assertEquals("gemini", saved["modelProvider"]?.jsonPrimitive?.content)
            assertEquals("synthetic-android-gemini-key", saved["apiKey"]?.jsonPrimitive?.content)
            // The providers endpoint is not needed: Antigravity's connection kinds are fixed.
            assertTrue(server.requests.none { it.first.contains("/providers/") })
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("account-sign-in").fetchSemanticsNodes().isEmpty()
            }
            waitText("Usage non consulté")
            compose.onNode(hasContentDescription("Gemini, ", substring = true)).performClick()
            waitText("Consultez l’usage de votre projet dans le tableau de bord Google.")
            openMenu()
            compose.onNodeWithText("Remplacer la clé API").assertExists()
        }
    }

    @Test
    fun `Antigravity composes Google Cloud credentials, project and region into one key`() {
        val server = Accounts()
        journey(
            server,
            { request, _ ->
                when ("${request.method} ${request.path}") {
                    "POST /api/installations/fixture/api/accounts" -> {
                        val account =
                            """{"id":"cloud","provider":"antigravity","name":"Cloud","modelProvider":"google-cloud","modelProviderName":"Google Cloud","state":"ready","status":"next"}"""
                        server.accounts += account
                        """{"kind":"connected","account":$account}"""
                    }
                    else -> null
                }
            },
        ) {
            openAntigravity()
            compose.onNode(hasText("Google Cloud") and hasClickAction()).performClick()
            waitText("Choisir un fichier JSON")
            compose.onNodeWithText("Nom").performTextInput("Cloud")
            val credentials = compose.onNode(hasText("Identifiants JSON") and hasSetTextAction())
            credentials.performTextInput("{not json")
            waitText("Ce fichier n’est pas un JSON valide.")
            credentials.performTextClearance()
            credentials.performTextInput(
                """{"type":"service_account","client_email":"agent@cairn-test.iam.gserviceaccount.com"}"""
            )
            compose
                .onNode(hasText("Projet") and hasSetTextAction())
                .performScrollTo()
                .performTextInput("cairn-test")
            capture("antigravity-google-cloud-light")
            compose.onNodeWithText("Enregistrer les identifiants").performScrollTo().performClick()
            compose.waitUntil(15000) {
                server.requests.any { it.first == "POST /api/installations/fixture/api/accounts" }
            }
            val saved = savedAccount(server)
            assertEquals("google-cloud", saved["modelProvider"]?.jsonPrimitive?.content)
            val key = wireJson.parseToJsonElement(saved.getValue("apiKey").jsonPrimitive.content)
            assertEquals(
                "service_account",
                key.jsonObject["credentials"]?.jsonObject?.get("type")?.jsonPrimitive?.content,
            )
            assertEquals("cairn-test", key.jsonObject["project"]?.jsonPrimitive?.content)
            // A blank region is left to the server, which defaults to global.
            assertFalse("location" in key.jsonObject)
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("account-sign-in").fetchSemanticsNodes().isEmpty()
            }
            compose.onNode(hasContentDescription("Cloud, ", substring = true)).performClick()
            openMenu()
            waitText("Remplacer les identifiants")
        }
    }

    @Test
    fun `an Antigravity Google account signs in directly beside the terms notice`() {
        val server = Accounts()
        journey(
            server,
            { request, _ ->
                when ("${request.method} ${request.path}") {
                    "POST /api/installations/fixture/api/accounts" -> {
                        server.signIn =
                            """{"accountId":"00000000-0000-4000-8000-00000000a6c1","provider":"antigravity","state":"pending","phase":"authorizing","url":"https://accounts.google.com/o/oauth2/auth?fixture=1","acceptsCode":true}"""
                        server.accounts +=
                            """{"id":"00000000-0000-4000-8000-00000000a6c1","provider":"antigravity","name":"Perso","state":"pending","status":"signIn"}"""
                        """{"kind":"signIn","signIn":${server.signIn}}"""
                    }
                    "POST /api/installations/fixture/api/accounts/sign-in/code" -> {
                        server.signIn =
                            """{"accountId":"00000000-0000-4000-8000-00000000a6c1","provider":"antigravity","state":"complete","phase":"verifying"}"""
                        server.accounts[0] =
                            """{"id":"00000000-0000-4000-8000-00000000a6c1","provider":"antigravity","name":"Perso","email":"perso@example.test","modelProvider":"google","modelProviderName":"Google account","state":"ready","status":"paused","enabled":false,"antigravityQuota":{"stale":true,"windows":[{"id":"weekly","label":"Weekly · Gemini Models","remainingPercent":75}]}}"""
                        """{"kind":"completed","done":true}"""
                    }
                    "POST /api/installations/fixture/api/accounts/00000000-0000-4000-8000-00000000a6c1/sign-in" -> {
                        server.signIn =
                            """{"accountId":"00000000-0000-4000-8000-00000000a6c1","provider":"antigravity","state":"pending","phase":"authorizing","url":"https://accounts.google.com/o/oauth2/auth?fixture=2","acceptsCode":true}"""
                        """{"kind":"signIn","signIn":${server.signIn}}"""
                    }
                    else -> null
                }
            },
        ) {
            openAntigravity()
            compose.onNode(hasText("Compte Google") and hasClickAction()).performClick()
            compose.onNodeWithText("Nom").performTextInput("Perso")
            waitText("Gardez ce compte pour vous")
            capture("antigravity-google-notice-light")
            compose.onNodeWithText("Continuer vers la connexion").performScrollTo().performClick()
            waitText("Collez le code affiché par Google")
            val added = savedAccount(server)
            assertEquals("antigravity", added["provider"]?.jsonPrimitive?.content)
            assertNull(added["modelProvider"]?.takeUnless { it is JsonNull })
            assertNull(added["apiKey"]?.takeUnless { it is JsonNull })
            compose.onNodeWithText("Ouvrir la connexion Google").assertExists()
            capture("antigravity-google-sign-in-light")
            compose.onNodeWithText("Code d’autorisation Google").performTextInput("google-code")
            compose.onNodeWithText("Terminer la connexion").performScrollTo().performClick()
            compose.waitUntil(15000) {
                server.requests.any {
                    it.first == "POST /api/installations/fixture/api/accounts/sign-in/code"
                }
            }
            waitText("perso@example.test")
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("account-sign-in").fetchSemanticsNodes().isEmpty()
            }
            // Reconnecting a Google account signs in again directly.
            compose.onNode(hasContentDescription("Perso, ", substring = true)).performClick()
            waitText(
                "Ces valeurs datent. Activez « Utiliser pour les nouvelles exécutions » pour vérifier le quota."
            )
            openMenu()
            compose.onNodeWithText("Reconnecter").performClick()
            compose.waitUntil(15000) {
                server.requests.any {
                    it.first ==
                        "POST /api/installations/fixture/api/accounts/00000000-0000-4000-8000-00000000a6c1/sign-in"
                }
            }
        }
    }

    @Test
    fun `one page gathers every connection, what waits for the owner first`() {
        val linear =
            Mcp(
                id = "00000000-0000-4000-8000-00000000b001",
                name = "Linear",
                enabled = true,
                state = "needs-auth",
                auth = "oauth",
                transport = "http",
                url = "https://mcp.linear.app/mcp",
                checkedAt = null,
                enabledTools = null,
                signedIn = false,
            )
        val docs = linear.copy(id = "docs", name = "Docs", state = "connected", auth = "none")
        val server = Accounts().apply { accounts += work }
        journey(
            server,
            { request, _ ->
                when (request.path!!.substringBefore('?')) {
                    "/api/installations/fixture/api/accounts" ->
                        """{"accounts":[$work],"signIn":null,"required":["claude","opencode"]}"""
                    "/api/installations/fixture/api/agents" ->
                        """{"agents":[${wireJson.encodeToString(newAgent().copy(id = WORK_REVISION, name = "A", provider = "claude"))}]}"""
                    "/api/installations/fixture/api/mcps" ->
                        """{"mcps":[${wireJson.encodeToString(linear)},${wireJson.encodeToString(docs)}]}"""
                    "/api/installations/fixture/api/plugins" ->
                        """{"packages":[{"id":"github","status":"active","active":"1.0.0","manifest":{"id":"github","name":"GitHub","version":"1.0.0","apiVersion":2,"capabilities":[]},"builtin":true,"versions":[],"setup":null}],"connections":[],"capabilities":[]}"""
                    else -> null
                }
            },
            start = ConnectionKind.All,
        ) {
            waitText("Work")
            waitText("GitHub")
            waitText("Linear")
            waitText("Vos agents ont besoin d’un compte")
            fun top(tag: String) = compose.onNodeWithTag(tag).getUnclippedBoundsInRoot().top
            // An agent runs on Claude Code; none runs on OpenCode.
            val attention = hasAnyAncestor(hasTestTag("connections-attention"))
            compose.onNode(hasText("Claude Code") and attention).assertExists()
            compose.onNode(hasText("OpenCode") and attention).assertDoesNotExist()
            compose.onNode(hasText("Linear") and attention).assertExists()
            assertTrue(top("connections-attention") < top("connections-accounts"))
            assertTrue(top("connections-accounts") < top("plugin-github"))
            assertTrue(top("plugin-github") < top("mcps-Connected"))
            capture("connections-all")

            compose.onNodeWithContentDescription("Rechercher").performClick()
            compose
                .onNodeWithText("Rechercher un nom, une URL ou un outil")
                .performTextInput("linear")
            compose.onNodeWithTag("connections-accounts").assertDoesNotExist()
            compose.onNodeWithTag("plugin-github").assertDoesNotExist()
            compose.onNode(hasText("Linear") and attention).assertExists()
            compose.onNodeWithContentDescription("Fermer la recherche").performClick()
            compose.onNodeWithTag("plugin-github").assertExists()

            compose
                .onNode(
                    hasText("Services", substring = true) and
                        hasAnyAncestor(hasTestTag("connection-kinds"))
                )
                .performClick()
            compose.onNodeWithTag("connections-attention").assertDoesNotExist()
            compose.onNodeWithTag("connections-accounts").assertDoesNotExist()
            compose.onNodeWithTag("plugin-github").assertExists()

            compose.onNodeWithContentDescription("Ajouter une connexion").performClick()
            compose.onNodeWithTag("add-connection").assertExists()
            capture("connections-add")
            compose.onNodeWithText("Serveur MCP").performScrollTo().performClick()
            compose.onNodeWithTag("add-connection").assertDoesNotExist()
            waitText("Ajouter un MCP")
        }
    }

    @Test
    fun `a kind that cannot be read says so instead of looking empty`() {
        val server = Accounts().apply { accounts += work }
        journey(
            server,
            { request, _ ->
                "not json".takeIf { request.path!!.endsWith("/api/plugins") }
            },
            start = ConnectionKind.All,
        ) {
            waitText("Work")
            waitText("Indisponible pour l’instant.")
            compose.onNodeWithText("Aucun service installé.").assertDoesNotExist()
        }
    }
}
