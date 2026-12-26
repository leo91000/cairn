package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import build.cairn.app.data.*
import build.cairn.contracts.RuleCatalogAgent
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class RulesCreationDeviceTest : RulesCreationCases() {
    @Test
    fun quickScheduleCreatesAnEditableClockRuleAndRunsItNow() {
        val requestBody = AtomicReference<JsonObject>()
        val previewBody = AtomicReference<JsonObject>()
        val runs = AtomicInteger(0)
        val opened = AtomicReference<String>()
        val id = "00000000-0000-4000-8000-000000000020"
        val chatId = "00000000-0000-4000-8000-000000000021"
        val nextTriggering = "00000000-0000-4000-8000-000000000022"
        fun triggering(triggeringId: String) =
            """
            {"id":"$triggeringId","ruleId":"$id","version":1,"status":"completed","createdAt":1,
             "updatedAt":1,"actions":1,"detailsVisible":true,
             "steps":[{"nodeId":"start_agent","label":"","kind":"startAgent","status":"completed",
             "result":{"conversationId":"$chatId"},"attempts":1,"startedAt":1}]}
        """
                .trimIndent()
        val catalog =
            rootSchemaCatalog()
                .copy(
                    agents =
                        listOf(
                            RuleCatalogAgent(
                                agentId = MAIN_AGENT_ID,
                                name = "Agent principal",
                                native = false,
                            )
                        )
                )
        fun reply(body: String) =
            MockResponse().setHeader("Content-Type", "application/json").setBody(body)
        fun saved(input: JsonObject) =
            """
            {"id":"$id","creatorAccountId":"fixture-account","definition":${input.getValue("definition")},
             "source":"app","revision":"revision","version":1,"createdAt":0,"updatedAt":0,"nextRun":1796000000000,
             "nativeAuthority":false,"allowed":{"runNow":true,"edit":true,"enable":false,
             "disable":true,"duplicate":true,"delete":true,"emergencyPause":true,
             "liftBudget":false,"viewDetails":true},"blocks":[],"warnings":[]}
        """
                .trimIndent()
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl!!.encodedPath
                        return when {
                            path.endsWith("/hook-rules/catalog") ->
                                reply(wireJson.encodeToString(catalog))
                            path.endsWith("/hook-rules/schedule/preview") -> {
                                previewBody.set(
                                    wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                                )
                                reply(
                                    """{"timezone":"Fixture/MissingZone","occurrences":[1796000000000]}"""
                                )
                            }
                            path.endsWith("/hook-rules/$id/run") -> {
                                val triggeringId =
                                    if (runs.incrementAndGet() == 1) id else nextTriggering
                                reply(triggering(triggeringId))
                            }
                            path.endsWith("/hook-rules/$id/triggerings") -> {
                                val entries =
                                    if (runs.get() == 1) listOf(id) else listOf(nextTriggering, id)
                                val encoded = entries.joinToString(",", transform = ::triggering)
                                reply("""{"triggerings":[$encoded],"withoutEffect":0}""")
                            }
                            path.endsWith("/hook-rule-triggerings/$id") -> reply(triggering(id))
                            path.endsWith("/hook-rules/$id/versions") ->
                                reply("""{"versions":[{"version":1,"source":"app","savedAt":1}]}""")
                            path.endsWith("/hook-rules/$id") && requestBody.get() != null ->
                                reply(saved(requestBody.get()))
                            path.endsWith("/hook-rules") && request.method == "POST" -> {
                                val input =
                                    wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                                requestBody.set(input)
                                reply(saved(input))
                            }
                            path.endsWith("/hook-rules") -> reply("""{"rules":[]}""")
                            path == "/api/account/session" -> reply(beaconAccountFixture())
                            path == "/api/installations" -> reply(beaconInstallationsFixture())
                            path.endsWith("/api/projects") -> reply("""{"projects":[]}""")
                            path.endsWith("/api/agents") -> reply("""{"agents":[]}""")
                            path.endsWith("/api/mcps") -> reply("""{"mcps":[]}""")
                            else -> reply("[]")
                        }
                    }
                }
            val origin = server.url("/").toString()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    NoOpSessionVault(),
                    beaconOrigin = "",
                )
            val ui = FixtureUi(compose)
            val restoration = StateRestorationTester(compose)
            try {
                ui.setContent(vm, restoration) {
                    LaunchedEffect(Unit) {
                        if (vm.state.first { it.ready }.installation == null) vm.connect(origin)
                    }
                    val state by vm.state.collectAsState()
                    if (state.installation != null)
                        CairnTheme {
                            RulesScreen(vm, state, openConversation = { opened.set(it) }, edit = {})
                        }
                }
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasText("Créer une règle") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Créer une règle").performClick()
                compose.onNodeWithText("Programmer un agent").performClick()
                val name = "Revue du matin".padEnd(99, 'a') + "📚"
                compose.onNodeWithText("Nom").performTextInput(name)
                compose.onNodeWithText("Brief").performTextInput("Examiner les changements.")
                compose.waitUntil(10000) { previewBody.get() != null }
                assertEquals("0 9 * * *", previewBody.get().text("cron"))
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText(" UTC", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Créer la règle").performScrollTo().performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithText("Lancer maintenant")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                val definition = requestBody.get().obj("definition")!!
                assertEquals(name, definition.text("name"))
                compose.onNodeWithText("Prochaine exécution", substring = true).assertExists()
                assertEquals("clock", definition.obj("trigger").text("type"))
                assertEquals("0 9 * * *", definition.obj("trigger").text("cron"))
                assertEquals(
                    "ruleConversationWorking",
                    definition
                        .list("steps")
                        .single()
                        .obj("condition")
                        .obj("condition")
                        .text("type"),
                )
                compose.onNodeWithText("Lancer maintenant").performClick()
                compose.waitUntil(10000) { runs.get() == 1 }
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText("1 action · v1").fetchSemanticsNodes().isNotEmpty()
                }

                fun expandTriggering() {
                    compose.onNodeWithText("1 action · v1").performScrollTo().performClick()
                    compose.waitUntil(10000) {
                        compose
                            .onAllNodesWithText("Ouvrir la conversation")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                }

                expandTriggering()
                compose.onNodeWithText("Ouvrir la conversation").performScrollTo().performClick()
                assertEquals(chatId, opened.get())

                restoration.emulateSavedInstanceStateRestore()
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText("1 action · v1").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("Ouvrir la conversation").assertDoesNotExist()
                expandTriggering()

                compose.onNodeWithText("Lancer maintenant").performScrollTo().performClick()
                compose.waitUntil(10000) {
                    runs.get() == 2 &&
                        compose.onAllNodesWithText("1 action · v1").fetchSemanticsNodes().size == 2
                }
                compose.onNodeWithText("Versions").performScrollTo().performClick()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Enregistrée depuis les applications")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
            } finally {
                ui.close()
            }
        }
    }
}
