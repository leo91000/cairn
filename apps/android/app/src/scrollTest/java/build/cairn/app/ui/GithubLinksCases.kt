package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.app.data.CairnApi
import build.cairn.app.data.Chat
import build.cairn.app.data.ChatExecution
import build.cairn.app.data.ConversationExecution
import build.cairn.app.data.SessionVault
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

abstract class GithubLinksCases {
    @get:Rule val compose = createComposeRule()

    private val chatId = "2a8c541e-da31-5626-abc9-62a7fb054a7b"
    private val projectId = "ee01d0bc-fec6-443a-b926-9574e3f78e62"
    private val secondProjectId = "fd4e0f9f-325a-4f2c-9d98-64e79f9d3182"
    private val chat =
        Chat(
            id = chatId,
            title = "Release",
            revision = "original",
            execution = ConversationExecution(chatId = chatId, status = "succeeded"),
        )
    private val sha = "a".repeat(40)
    private val requests = CopyOnWriteArrayList<RecordedRequest>()

    private fun fixture(
        server: MockWebServer,
        initial: Boolean = true,
        unavailable: Boolean = false,
        sameOrigin: Boolean = false,
    ): CairnApi {
        val otherRepository = if (sameOrigin) "org/one" else "org/two"
        val linked = AtomicBoolean(initial)
        val alerted = AtomicBoolean(initial)
        val reminder = AtomicBoolean(false)
        val pushed = AtomicBoolean(false)
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    requests += request
                    if (request.method == "POST") {
                        val body =
                            Json.parseToJsonElement(request.body.clone().readUtf8()).jsonObject
                        when (body["action"]!!.jsonPrimitive.content) {
                            "link" -> linked.set(true)
                            "remind" -> reminder.set(body["events"]!!.jsonArray.isNotEmpty())
                            "unlink" -> linked.set(false)
                            "ack" -> alerted.set(false)
                            "refresh" -> pushed.set(true)
                        }
                    }
                    val alerts = if (alerted.get()) """["conflicts"]""" else "[]"
                    val events = if (reminder.get()) """["failures"]""" else "[]"
                    val head = if (pushed.get()) "b".repeat(40) else sha
                    val at = if (pushed.get()) 12346 else 12345
                    val pull =
                        """{"chatId":"$chatId","projectId":"$projectId","repository":"org/one","number":42,"kind":"pull","status":"open","observedAt":$at,"unavailable":$unavailable,"headSha":"$head","mergeable":"conflicting","review":"changes_requested","checks":"failure","blocking":["Tests"],"events":$events,"alerts":$alerts}"""
                    val issue =
                        """{"chatId":"$chatId","projectId":"$secondProjectId","repository":"$otherRepository","number":42,"kind":"issue","status":"closed","observedAt":12345,"unavailable":false,"blocking":[],"events":[],"alerts":[]}"""
                    val url = request.requestUrl!!
                    val links =
                        when {
                            url.queryParameter("repository") == "org/two" &&
                                url.queryParameter("number") == "42" -> issue
                            url.queryParameter("alertsOnly") == "true" && !alerted.get() -> ""
                            linked.get() -> pull
                            else -> ""
                        }
                    return MockResponse()
                        .setBody(
                            """{"links":[$links],"projects":[{"projectId":"$projectId","repository":"org/one"},{"projectId":"$secondProjectId","repository":"$otherRepository"}]}"""
                        )
                }
            }
        return startApi(server)
    }

    private fun startApi(server: MockWebServer): CairnApi {
        server.start()
        val vault =
            object : SessionVault {
                override fun read(origin: String): String? = null

                override fun write(origin: String, cookie: String?) {}
            }
        return CairnApi(server.url("/"), vault).apply { csrf = "fixture" }
    }

    private fun waitFor(label: String) {
        compose.waitUntil(10000) {
            compose.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun click(label: String) {
        waitFor(label)
        compose.onNodeWithText(label).performScrollTo().assertIsEnabled().performClick()
    }

    private fun posts() =
        requests
            .filter { it.method == "POST" }
            .map {
                assertEquals("/api/chats/$chatId/github-links", it.requestUrl!!.encodedPath)
                assertEquals("fixture", it.getHeader("X-CSRF-Token"))
                Json.parseToJsonElement(it.body.clone().readUtf8()).jsonObject
            }

    @Test
    fun personalRemindersAndAgentWaitUseSeparateRequestsAndOnlyTheWaitPinsTheHead() {
        MockWebServer().use { server ->
            val api = fixture(server, initial = false)
            val closed = AtomicBoolean(false)
            compose.setContent {
                CairnTheme { ConversationGithubLinks(api, chat, true) { closed.set(true) } }
            }
            waitFor("Lier")
            compose.onNodeWithTag("github-number").performTextInput("42")
            click("Lier")
            waitFor("Blocages · Tests")
            compose.onNodeWithText("Conflit", substring = true).assertExists()
            click("Configurer le suivi")
            click("Contrôle requis en échec ou annulé")
            click("Enregistrer mes rappels")
            waitFor("Mes alertes · Contrôle requis en échec ou annulé")
            click("Configurer le suivi")
            click("Programmer la reprise de l’agent")
            compose.waitUntil(10000) { closed.get() }
            val writes = posts()
            assertEquals(
                listOf("link", "remind", "wait"),
                writes.map { it["action"]!!.jsonPrimitive.content },
            )
            assertTrue(
                writes.all {
                    it["projectId"] == JsonPrimitive(projectId) &&
                        it["repository"] == JsonPrimitive("org/one") &&
                        it["number"] == JsonPrimitive(42)
                }
            )
            assertEquals(JsonArray(listOf(JsonPrimitive("failures"))), writes[1]["events"])
            assertFalse("headSha" in writes[1])
            assertFalse("expectedRevision" in writes[1])
            assertEquals(JsonPrimitive("original"), writes[2]["expectedRevision"])
            assertEquals(JsonPrimitive(sha), writes[2]["headSha"])
            assertEquals(JsonPrimitive(3600), writes[2]["timeoutSeconds"])
            assertEquals(writes[1]["events"], writes[2]["events"])
        }
    }

    @Test
    fun planAndCompactionKeepPersonalRemindersWithoutOfferingAgentResumption() {
        MockWebServer().use { server ->
            val api = fixture(server)
            val turn = mutableStateOf(ChatExecution(messageId = chatId, plan = true))
            compose.setContent {
                val current =
                    chat.copy(execution = chat.execution!!.copy(chatExecution = turn.value))
                CairnTheme { ConversationGithubLinks(api, current, true) {} }
            }
            click("Configurer le suivi")
            fun assertPlan() {
                compose
                    .onNodeWithText("Après un tour en mode Plan", substring = true)
                    .assertExists()
                compose.onNodeWithText("Programmer la reprise de l’agent").assertDoesNotExist()
            }
            assertPlan()
            turn.value = ChatExecution(messageId = chatId, operation = "compact", afterPlan = true)
            assertPlan()
            click("Contrôle requis en échec ou annulé")
            click("Enregistrer mes rappels")
            waitFor("Mes alertes · Contrôle requis en échec ou annulé")
            assertEquals(JsonPrimitive("remind"), posts().single()["action"])
        }
    }

    @Test
    fun twoProjectsSharingOneRepositoryKeepSeparateLinkIdentities() {
        MockWebServer().use { server ->
            val api = fixture(server, sameOrigin = true)
            compose.setContent {
                CairnTheme { ConversationGithubLinks(api, chat, true) {} }
            }
            waitFor("Lier")
            compose.onNodeWithTag("github-number").performTextInput("42")
            compose.onNodeWithText("Lier").assertIsNotEnabled()
            click("org/one · ee01d0bc")
            waitFor("org/one · fd4e0f9f")
            compose.onNodeWithText("org/one · fd4e0f9f").performClick()
            compose.onNodeWithTag("github-number").performTextInput("42")
            click("Lier")
            compose.waitUntil(10000) { requests.any { it.method == "POST" } }
            assertEquals(JsonPrimitive(secondProjectId), posts().single()["projectId"])
        }
    }

    @Test
    fun replacingTheRepositoryClearsTheDraftAndKeepsBothLinksIndependent() {
        MockWebServer().use { server ->
            fun link(repository: String, unavailable: Boolean) =
                """{"chatId":"$chatId","projectId":"$projectId","repository":"$repository","number":42,"kind":"pull","status":"open","observedAt":12345,"unavailable":$unavailable,"blocking":[],"events":[],"alerts":[]}"""
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        requests += request
                        val writes = requests.count { it.method == "POST" }
                        val repository = if (writes == 0) "org/one" else "Org/New"
                        val links = buildList {
                            if (writes < 3) add(link("org/one", unavailable = writes > 0))
                            if (writes >= 2) add(link("org/new", unavailable = false))
                        }
                        return MockResponse()
                            .setBody(
                                """{"links":[${links.joinToString()}],"projects":[{"projectId":"$projectId","repository":"$repository"}]}"""
                            )
                    }
                }
            val api = startApi(server)
            compose.setContent {
                CairnTheme { ConversationGithubLinks(api, chat, true) {} }
            }

            waitFor("org/one · PR #42")
            val number = compose.onNodeWithTag("github-number")
            number.performTextInput("17")
            click("Actualiser")
            waitFor("Org/New")
            compose.onNodeWithText("Lier").assertIsNotEnabled()
            number.performTextInput("42")
            click("Lier")
            waitFor("org/new · PR #42")
            compose.onNodeWithText("org/one · PR #42").assertExists()
            number.performTextInput("42")
            waitFor("Déjà lié à cette conversation.")
            compose.onNodeWithText("Lier").assertIsNotEnabled()

            compose.onAllNodesWithText("Délier")[0].performScrollTo().performClick()
            compose.onNodeWithText("Délier org/one #42 ?").assertExists()
            compose.onNodeWithText("Confirmer").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("org/one · PR #42").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithText("org/new · PR #42").assertExists()
            assertEquals(
                listOf("refresh" to "org/one", "link" to "Org/New", "unlink" to "org/one"),
                posts().map {
                    it["action"]!!.jsonPrimitive.content to it["repository"]!!.jsonPrimitive.content
                },
            )
        }
    }

    @Test
    fun changingConversationWhileEditingBlocksAnAgentWait() {
        MockWebServer().use { server ->
            val api = fixture(server)
            val current = mutableStateOf(chat)
            compose.setContent {
                CairnTheme { ConversationGithubLinks(api, current.value, true) {} }
            }
            click("Configurer le suivi")
            click("Décisions de revue")
            compose.onNodeWithText("Programmer la reprise de l’agent").assertIsEnabled()
            compose.runOnIdle { current.value = chat.copy(revision = "changed") }
            waitFor("La conversation a changé. Vérifiez-la avant de programmer une reprise.")
            compose.onNodeWithText("Programmer la reprise de l’agent").assertDoesNotExist()
            assertTrue(posts().isEmpty())
        }
    }

    @Test
    fun changingHeadWhileEditingRequiresReviewingTheNewCommit() {
        MockWebServer().use { server ->
            val api = fixture(server)
            compose.setContent {
                CairnTheme { ConversationGithubLinks(api, chat, true) {} }
            }
            click("Configurer le suivi")
            click("Décisions de revue")
            compose.onNodeWithText("Programmer la reprise de l’agent").assertIsEnabled()
            click("Actualiser")
            waitFor("Le commit a changé. Fermez le suivi et vérifiez la nouvelle version.")
            compose.onNodeWithText("Programmer la reprise de l’agent").assertDoesNotExist()
            click("Réduire")
            click("Configurer le suivi")
            compose.onNodeWithText("Programmer la reprise de l’agent").assertIsNotEnabled()
            assertEquals(JsonPrimitive("refresh"), posts().single()["action"])
        }
    }

    @Test
    fun unavailableSourceHidesStaleStatusAndStillAllowsRemoval() {
        MockWebServer().use { server ->
            val api = fixture(server, unavailable = true)
            compose.setContent {
                CairnTheme { ConversationGithubLinks(api, chat, true) {} }
            }
            waitFor("État inconnu. Vérifiez l’accès à GitHub ou actualisez.")
            compose.onNodeWithText("Blocages · Tests").assertDoesNotExist()
            click("Configurer le suivi")
            compose.onNodeWithText("Programmer la reprise de l’agent").assertDoesNotExist()
            compose.onNodeWithText("Enregistrer mes rappels").assertIsNotEnabled()
            click("Délier")
            compose.onNodeWithText("Confirmer").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Délier").fetchSemanticsNodes().isEmpty()
            }
            assertEquals(JsonPrimitive("unlink"), posts().single()["action"])
        }
    }

    @Test
    fun acknowledgingInTheFeedDoesNotOpenTheChatAndSearchUsesTheExactRepository() {
        MockWebServer().use { server ->
            val api = fixture(server)
            var opened: String? = null
            compose.setContent {
                CairnTheme {
                    Box(Modifier.safeDrawingPadding()) {
                        GithubInbox(api, listOf(chat)) { opened = it }
                    }
                }
            }
            compose.onNodeWithContentDescription("Rappels et recherche GitHub").performClick()
            waitFor("org/one · PR #42")
            click("Effacer ce rappel")
            waitFor("Aucun rappel.")
            assertEquals(JsonPrimitive("ack"), posts().single()["action"])
            assertEquals(JsonPrimitive("org/one"), posts().single()["repository"])
            compose.runOnIdle { assertNull(opened) }
            compose.onNodeWithTag("github-query").performTextInput("org/two#42")
            click("Rechercher")
            waitFor("org/two · Ticket #42")
            compose.onNodeWithText("org/one · PR #42").assertDoesNotExist()
            click("Release")
            compose.runOnIdle { assertEquals(chatId, opened) }
        }
    }
}
