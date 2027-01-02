package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*

/** Both Android test environments exercise the production account API and sheet. */
internal fun ComposeContentTestRule.connectAcp(subscription: Boolean = false) {
    val challenge =
        """{"accountId":"fixture","provider":"acp","state":"pending","phase":"authorizing","url":"https://accounts.x.ai/device","code":"DEMO-1234"}"""
    val failCatalog = AtomicBoolean(subscription)
    val sent = CopyOnWriteArrayList<JsonObject>()
    val vibe = "Mistral Vibe 1.0 · Apache-2.0 · Python"
    val sameBinary = "SHA-256 ${"a".repeat(64)}"
    val first = "Local · Team 1 · manifest local-aaa · $sameBinary"
    val second = "Local · Team 1 · manifest local-bbb · $sameBinary"
    MockWebServer().use { server ->
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val result =
                        when ("${request.method} ${request.path?.substringBefore('?')}") {
                            "GET /api/installations" -> beaconInstallationsFixture()
                            "GET /api/account/session" -> beaconAccountFixture("fixture")
                            "GET /api/installations/fixture/api/accounts/providers/acp" ->
                                if (failCatalog.getAndSet(false))
                                    """{"kind":"unsupported","message":"Unavailable"}"""
                                else
                                    """{"kind":"available","providers":[
                                    {"id":"vibe-3.2.9","name":"$vibe"},
                                    {"id":"qualification-only-kiro-3.14.0","name":"Kiro"},
                                    {"id":"$GROK_BUILD","name":"Grok Build"},
                                    {"id":"local-aaa","name":"$first"},
                                    {"id":"local-bbb","name":"$second"}
                                ]}"""
                            "POST /api/installations/fixture/api/accounts" -> {
                                assertEquals("fixture", request.getHeader("X-CSRF-Token"))
                                sent +=
                                    wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                                if (subscription) """{"kind":"signIn","signIn":$challenge}"""
                                else
                                    """{"kind":"connected","account":{"id":"fixture","provider":"acp","name":"Studio","modelProvider":"local-bbb","state":"ready"}}"""
                            }
                            "GET /api/installations/fixture/api/overview" -> "{}"
                            else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                        }
                    return MockResponse().setBody(result)
                }
            }
        server.start()
        val vm =
            CairnViewModel(
                ApplicationProvider.getApplicationContext<Application>(),
                MemoryVault(),
                beaconOrigin = "",
            )
        FixtureUi(this).use { fixture ->
            var closed by mutableStateOf(false)
            var submitted by mutableStateOf(false)
            fixture.setContent(vm) {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated && !closed)
                        AccountSignInSheet(
                            vm,
                            state,
                            if (submitted && subscription)
                                wireJson.decodeFromString<build.cairn.contracts.AccountSignIn>(
                                    challenge
                                )
                            else null,
                            if (subscription) "codex" else ACP,
                            acpNames = listOf("MISTRAL VIBE", "Mistral Vibe 2"),
                            changed = { submitted = true },
                            close = { closed = true },
                        )
                }
            }
            if (subscription) {
                waitUntil(15000) {
                    onAllNodesWithText("Réessayer").fetchSemanticsNodes().isNotEmpty()
                }
                onNodeWithText("Continuer vers la connexion").assertIsEnabled()
                onNodeWithText("Réessayer").performScrollTo().performClick()
            }
            waitUntil(15000) {
                onAllNodesWithText("Mistral Vibe").fetchSemanticsNodes().isNotEmpty()
            }
            val submit = onNodeWithText("Préparer et connecter")
            onNodeWithText("AWS Kiro").assertIsNotEnabled()
            if (!subscription) {
                submit.assertIsNotEnabled()
                onNode(hasText("Clé API") and !isEnabled()).assertIsNotEnabled()
            }
            onNodeWithText("Mistral Vibe").performScrollTo().performClick()
            onNodeWithTag("acp-search").assertDoesNotExist()
            onNode(hasText("Mistral Vibe 3") and hasSetTextAction()).assertExists()
            onNodeWithText(vibe).assertDoesNotExist()
            onNodeWithText("Détails techniques").performScrollTo().performClick()
            onNodeWithText(vibe).assertExists()
            onNodeWithText("Nom").performScrollTo().performTextReplacement("Studio")
            val key = onNode(hasText("Clé API") and hasSetTextAction())
            key.performScrollTo().performTextInput("synthetic-vibe-key")
            submit.assertIsEnabled()
            onNodeWithText("Grok Build").performScrollTo().performClick()
            onNodeWithText("Se connecter à Grok").assertIsEnabled()
            key.assertDoesNotExist()
            if (subscription) {
                onNodeWithText("Se connecter à Grok").performScrollTo().performClick()
                waitUntil(15000) {
                    onAllNodesWithText("DEMO-1234").fetchSemanticsNodes().isNotEmpty()
                }
                onNodeWithText("Confirmez ce code sur le site de xAI").assertExists()
                val input = sent.single()
                assertEquals(ACP, input["provider"]?.jsonPrimitive?.content)
                assertEquals(GROK_BUILD, input["modelProvider"]?.jsonPrimitive?.content)
                assertEquals("Studio", input["name"]?.jsonPrimitive?.content)
                assertNull(input["apiKey"]?.jsonPrimitive?.contentOrNull)
                return
            }
            onNodeWithText("Autre moteur ACP").performScrollTo().performClick()
            val firstLabel = "Local · Team 1 · aaa"
            val secondLabel = "Local · Team 1 · bbb"
            onNodeWithText(firstLabel).performScrollTo().performClick()
            key.assertIsEnabled()
            onNodeWithText("Détails techniques").performScrollTo().performClick()
            onNodeWithText(first).assertExists()
            submit.assertIsNotEnabled()
            assertTrue(sent.isEmpty())
            onNodeWithText(secondLabel).assertExists()
            onNodeWithTag("acp-search").performScrollTo().performTextInput("Team local-bbb")
            onNodeWithText(firstLabel).assertDoesNotExist()
            onNodeWithText(secondLabel).performScrollTo().performClick()
            key.performScrollTo().performTextInput("synthetic-second-key")
            submit.performScrollTo().performClick()
            waitUntil(15000) {
                onAllNodesWithText("Préparer et connecter").fetchSemanticsNodes().isEmpty()
            }
            assertTrue(closed)
            val input = sent.single()
            assertEquals("acp", input["provider"]?.jsonPrimitive?.content)
            assertEquals("local-bbb", input["modelProvider"]?.jsonPrimitive?.content)
            assertEquals("Studio", input["name"]?.jsonPrimitive?.content)
            assertEquals("synthetic-second-key", input["apiKey"]?.jsonPrimitive?.content)
        }
    }
}
