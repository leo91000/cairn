package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*

/** Both Android test environments exercise the production account API and sheet. */
internal fun ComposeContentTestRule.connectAcp() {
    val sent = CopyOnWriteArrayList<JsonObject>()
    val vibe = "Mistral Vibe 1.0 · Apache-2.0 · Python"
    val sameBinary = "Local · Team 1 · SHA-256 ${"a".repeat(64)}"
    val first = "$sameBinary · manifest local-aaa"
    val second = "$sameBinary · manifest local-bbb"
    MockWebServer().use { server ->
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val result =
                        when ("${request.method} ${request.path?.substringBefore('?')}") {
                            "GET /api/installations" -> beaconInstallationsFixture()
                            "GET /api/account/session" -> beaconAccountFixture("fixture")
                            "GET /api/installations/fixture/api/accounts/providers/acp" ->
                                """{"kind":"available","providers":[
                                    {"id":"gemini-v1","name":"Gemini CLI 1.0"},
                                    {"id":"vibe-v1","name":"$vibe"},
                                    {"id":"qualification-only-kiro","name":"Kiro"},
                                    {"id":"local-aaa","name":"$first"},
                                    {"id":"local-bbb","name":"$second"}
                                ]}"""
                            "POST /api/installations/fixture/api/accounts" -> {
                                assertEquals("fixture", request.getHeader("X-CSRF-Token"))
                                sent +=
                                    wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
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
                            null,
                            "acp",
                            changed = {},
                            close = { closed = true },
                        )
                }
            }
            waitUntil(15000) { onAllNodesWithText(vibe).fetchSemanticsNodes().isNotEmpty() }
            val submit = onNodeWithText("Préparer et connecter")
            submit.assertIsNotEnabled()
            onNodeWithText("Kiro", substring = true).assertIsNotEnabled()
            onNode(hasText("Clé API") and !isEnabled()).assertIsNotEnabled()
            onNodeWithText("Nom de l’instance").performScrollTo().performTextInput("Studio")
            onNodeWithTag("acp-search").performScrollTo().performTextInput("python")
            onNodeWithText("Gemini CLI 1.0").assertDoesNotExist()
            onNodeWithText(vibe).performScrollTo().performClick()
            val key = onNode(hasText("Clé API") and hasSetTextAction())
            key.performScrollTo().performTextInput("synthetic-vibe-key")
            submit.assertIsEnabled()
            onNodeWithTag("acp-search").performScrollTo().performTextClearance()
            onNodeWithText("Gemini CLI 1.0").performScrollTo().performClick()
            submit.assertIsNotEnabled()
            assertTrue(sent.isEmpty())
            onNodeWithText(first).assertExists()
            onNodeWithText(second).assertExists()
            onNodeWithTag("acp-search").performScrollTo().performTextInput("Team local-bbb")
            onNodeWithText(first).assertDoesNotExist()
            onNodeWithText(second).performScrollTo().performClick()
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
