package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.app.diagnostics.PerfOperation
import build.cairn.app.diagnostics.PerfScreen
import build.cairn.app.diagnostics.Performance
import build.cairn.app.diagnostics.UploadCadence
import java.io.File
import java.util.concurrent.TimeUnit
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlinx.serialization.json.put
import okhttp3.mockwebserver.*
import org.junit.*

abstract class ChatSwipeCases {
    @get:Rule val compose = createComposeRule()
    private var incomingChat by mutableStateOf("")
    private val restoration = StateRestorationTester(compose)
    private val pager
        get() = compose.onNodeWithTag("conversation-pager")

    private val history
        get() = compose.onNodeWithTag("conversation-history")

    private lateinit var vm: CairnViewModel
    private lateinit var inputMode: InputModeManager
    private var expectedPages = 1
    private val historyRequests = java.util.concurrent.CopyOnWriteArrayList<String>()
    private val telemetryReports = java.util.concurrent.CopyOnWriteArrayList<String>()

    @Test
    fun viewingASavedSideAnswerKeepsItsReplyInView() =
        withChats(single = true, sideAnswer = true) {
            open("Chat récent")
            val tail =
                history
                    .fetchSemanticsNode()
                    .config[SemanticsProperties.VerticalScrollAxisRange]
                    .value()
            compose.runOnIdle { Assert.assertTrue(inputMode.requestInputMode(InputMode.Keyboard)) }
            compose.onNodeWithTag("side-question-button").assertDoesNotExist()
            // The activity owns the panel opener. Its Material sheet has a separate focus root.
            compose
                .onNodeWithContentDescription("Panneau de la conversation")
                .performSemanticsAction(SemanticsActions.RequestFocus)
                .assertIsFocused()
                .performClick()
            compose.onNodeWithTag("side-question-button").performClick()
            compose
                .onNodeWithContentDescription("Revenir au message d’origine")
                .performScrollTo()
                .performClick()
            compose.waitUntil(10000) {
                history
                    .fetchSemanticsNode()
                    .config[SemanticsProperties.VerticalScrollAxisRange]
                    .value() < tail / 2
            }
            compose.mainClock.advanceTimeBy(2000)
            compose.waitForIdle()
            Assert.assertTrue(
                history
                    .fetchSemanticsNode()
                    .config[SemanticsProperties.VerticalScrollAxisRange]
                    .value() < tail / 2
            )
            compose.onNodeWithContentDescription("Panneau de la conversation").assertIsFocused()
        }

    @Test
    fun sideQuestionsFillTheWindowAndKeepTheComposerVisible() =
        withChats(single = true, sideAnswer = true, canAskSideQuestion = true) {
            open("Chat récent")
            val window = compose.onRoot().fetchSemanticsNode().boundsInRoot
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose.onNodeWithTag("side-question-button").performClick()
            val screen = compose.onNodeWithTag("side-question-screen")
            val bounds = screen.fetchSemanticsNode().boundsInRoot
            Assert.assertEquals(window.width, bounds.width, 1f)
            Assert.assertTrue(bounds.height >= window.height)
            val field = compose.onNode(hasSetTextAction() and hasText("Votre question"))
            field.performClick().performTextInput("Et pour la suite ?")
            field.assertIsDisplayed()
            compose.onNodeWithContentDescription("Demander").assertIsDisplayed()
            compose.onNodeWithContentDescription("Fermer les questions à côté").assertIsDisplayed()
            screenshot("side-question-screen", screen)
        }

    @Test
    fun savedSideAnswersStayAccessibleInFullscreen() =
        withChats(single = true, sideAnswer = true) {
            open("Chat récent")
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose.onNodeWithText("Plein écran").performClick()
            compose.onNodeWithContentDescription("Quitter le plein écran").assertExists()
            compose.onNodeWithTag("side-question-button").assertDoesNotExist()
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose.onNodeWithTag("side-question-button").performClick()
            compose.onNodeWithContentDescription("Revenir au message d’origine").assertExists()
            compose.onNodeWithContentDescription("Retour au panneau").performClick()
            compose.onNodeWithTag("side-question-button").assertIsDisplayed()
        }

    @Test
    fun automaticPerformanceSharingUsesBeaconWithoutConversationContent() = withChats {
        // Another UI instance may already have consumed the process-wide interval.
        Performance.uploadCadence.tryAcquire()
        open("Chat récent")
        compose.runOnIdle {
            Performance.store.timing(PerfOperation.MARKDOWN, PerfScreen.CHAT, 1_000_000, true)
        }
        compose.waitUntil(20_000) { telemetryReports.isNotEmpty() }
        val text = telemetryReports.single()
        val report = wireJson.parseToJsonElement(text).jsonObject
        Assert.assertTrue(
            report.getValue("measurements").jsonObject.getValue("sequence").jsonPrimitive.long > 0
        )
        Assert.assertFalse(text.contains("Chat récent"))
        Assert.assertFalse(text.contains("cairn_session"))
        Assert.assertFalse(text.contains("fixture"))
    }

    @Test
    fun swipesNavigateInSelectorOrderPreserveDraftsAndRespectEnds() = withChats {
        open("Chat récent")
        compose.onNode(hasSetTextAction()).performTextInput("Brouillon récent")
        history.performTouchInput { swipeRight() }
        title("Chat récent").assertExists()
        history.performTouchInput { swipeLeft() }
        waitForChat("Chat intermédiaire")
        compose.onNode(hasSetTextAction()).performTextInput("Brouillon intermédiaire")
        restoration.emulateSavedInstanceStateRestore()
        waitForChat("Chat intermédiaire")
        compose.onNode(hasSetTextAction() and hasText("Brouillon intermédiaire")).assertExists()
        history.performTouchInput { swipeLeft() }
        waitForChat("Chat ancien")
        history.performTouchInput { swipeLeft() }
        title("Chat ancien").assertExists()
        history.performTouchInput { swipeRight() }
        waitForChat("Chat intermédiaire")
        compose.onNode(hasSetTextAction() and hasText("Brouillon intermédiaire")).assertExists()
        history.performTouchInput { swipeRight() }
        waitForChat("Chat récent")
        compose.onNode(hasSetTextAction() and hasText("Brouillon récent")).assertExists()
        // Switching replaces the detail route: Back returns directly to Fil.
        compose.onNodeWithContentDescription("Retour").performClick()
        compose.onNodeWithTag("fil").assertExists()
    }

    @Test
    fun verticalShortCancelledAndComposerGesturesDoNotNavigate() = withChats {
        open("Chat intermédiaire")
        val beforeScroll =
            history.fetchSemanticsNode().config[SemanticsProperties.VerticalScrollAxisRange].value()
        history.performTouchInput { swipeDown() }
        title("Chat intermédiaire").assertExists()
        Assert.assertTrue(
            history
                .fetchSemanticsNode()
                .config[SemanticsProperties.VerticalScrollAxisRange]
                .value() < beforeScroll
        )
        history.performTouchInput { swipe(center, center + Offset(-35f, 0f)) }
        title("Chat intermédiaire").assertExists()
        history.performTouchInput {
            down(Offset(width * .85f, centerY))
            moveTo(Offset(width * .65f, centerY), 300)
            cancel()
        }
        title("Chat intermédiaire").assertExists()
        compose.onNode(hasSetTextAction()).performTouchInput { swipeLeft() }
        title("Chat intermédiaire").assertExists()
        // A cancelled gesture must not leak its accumulated distance into the next one.
        history.performTouchInput { swipeRight() }
        waitForChat("Chat récent")
    }

    @Test
    fun fingerRevealsTheActualNeighborBeforeReleaseAndCanReturnToTheCurrentChat() = withChats {
        open("Chat récent")
        compose.waitUntil(10000) { hasReply("Chat intermédiaire", visible = false) }
        val bounds = pager.getUnclippedBoundsInRoot()
        val width = bounds.right.value - bounds.left.value
        pager.performTouchInput {
            down(Offset(this.width * .90f, height * .4f))
            moveTo(Offset(this.width * .48f, height * .4f), 350)
        }
        compose.waitForIdle()
        val current =
            compose
                .onNodeWithTag("chat-page:35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
                .getUnclippedBoundsInRoot()
        val next =
            compose
                .onNodeWithTag("chat-page:bd8d3a56-d149-50fb-add8-e245382bdd5b")
                .getUnclippedBoundsInRoot()
        Assert.assertTrue(
            "The current screen follows the finger",
            current.left.value < -width * .25f,
        )
        Assert.assertTrue("The next screen is already visible", next.left.value in 0f..width * .85f)
        Assert.assertEquals("Pages stay side by side", current.right.value, next.left.value, 1f)
        Assert.assertTrue(
            "The preview contains the real reply",
            hasReply("Chat intermédiaire", visible = true),
        )
        title("Chat récent").assertExists()
        screenshot("chat-swipe-preview-left")
        // Change your mind without lifting: the same screens follow the finger back.
        pager.performTouchInput {
            moveTo(Offset(this.width * .88f, height * .4f), 350)
            up()
        }
        waitForChat("Chat récent")
        Assert.assertEquals(
            0f,
            compose
                .onNodeWithTag("chat-page:35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
                .getUnclippedBoundsInRoot()
                .left
                .value,
            1f,
        )
        history.performTouchInput { swipeLeft() }
        waitForChat("Chat intermédiaire")
        pager.performTouchInput {
            down(Offset(this.width * .10f, height * .4f))
            moveTo(Offset(this.width * .52f, height * .4f), 350)
        }
        compose.waitForIdle()
        val previous =
            compose
                .onNodeWithTag("chat-page:35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
                .getUnclippedBoundsInRoot()
        val middle =
            compose
                .onNodeWithTag("chat-page:bd8d3a56-d149-50fb-add8-e245382bdd5b")
                .getUnclippedBoundsInRoot()
        Assert.assertTrue(
            "The previous screen is visible while swiping right",
            previous.right.value in 1f..width * .85f,
        )
        Assert.assertEquals(previous.right.value, middle.left.value, 1f)
        Assert.assertTrue(hasReply("Chat récent", visible = true))
        screenshot("chat-swipe-preview-right")
        pager.performTouchInput {
            moveTo(Offset(this.width * .12f, height * .4f), 350)
            up()
        }
        waitForChat("Chat intermédiaire")
    }

    private fun hasReply(chat: String, visible: Boolean): Boolean = compose.runOnIdle {
        val activity =
            androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry.getInstance()
                .getActivitiesInStage(androidx.test.runner.lifecycle.Stage.RESUMED)
                .first()
        fun descendants(view: android.view.View): Sequence<android.view.View> = sequence {
            yield(view)
            if (view is android.view.ViewGroup)
                for (index in 0 until view.childCount) yieldAll(descendants(view.getChildAt(index)))
        }
        descendants(activity.window.decorView).filterIsInstance<android.widget.TextView>().any {
            it.text.contains("de $chat") &&
                (!visible || it.getGlobalVisibleRect(android.graphics.Rect()))
        }
    }

    private fun screenshot(name: String, target: SemanticsNodeInteraction = compose.onRoot()) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        File(dir).mkdirs()
        File(dir, "$name.png").outputStream().use {
            target
                .captureToImage()
                .asAndroidBitmap()
                .compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
        }
    }

    @Test
    fun onlyTheSelectedChatKeepsALiveStreamWhileNeighborsStayPreviewed() = withChats {
        open("Chat récent")
        compose.waitUntil(10000) { hasReply("Chat intermédiaire", visible = false) }
        waitForChatStreams("35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
        history.performTouchInput { swipeLeft() }
        waitForChat("Chat intermédiaire")
        compose.waitUntil(10000) {
            hasReply("Chat ancien", visible = false) && hasReply("Chat récent", visible = false)
        }
        waitForChatStreams("bd8d3a56-d149-50fb-add8-e245382bdd5b")
    }

    @Test
    fun previewsDoNotFetchOlderHistoryUntilSelected() =
        withChats(paginated = true) {
            open("Chat récent")
            compose.waitUntil(10000) {
                hasReply("Chat intermédiaire", visible = false) &&
                    historyRequests.contains("35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
            }
            compose.waitForIdle()
            Assert.assertFalse(
                "A hidden preview must not page through history",
                historyRequests.contains("bd8d3a56-d149-50fb-add8-e245382bdd5b"),
            )
            history.performTouchInput { swipeLeft() }
            waitForChat("Chat intermédiaire")
            compose.waitUntil(10000) {
                historyRequests.contains("bd8d3a56-d149-50fb-add8-e245382bdd5b")
            }
        }

    /** Previews release their catch-up stream; only the settled page may stay connected. */
    private fun waitForChatStreams(vararg expected: String) {
        fun open() =
            vm.api.streamCalls
                .map { it.request().url.encodedPath }
                .filter {
                    it.startsWith("/api/installations/fixture/api/chats/") &&
                        it != "/api/installations/fixture/api/chats/stream"
                }
                .map {
                    it.removePrefix("/api/installations/fixture/api/chats/").removeSuffix("/stream")
                }
                .sorted()
        compose.waitUntil(10000) { open() == expected.sorted() }
        // Stay settled: no preview reconnects behind the selected chat.
        Thread.sleep(1500)
        compose.waitForIdle()
        Assert.assertEquals(expected.sorted(), open())
    }

    @Test fun notificationReopensItsRequestedChatAfterSwipingAwayFromIt() = notificationJourney()

    @Test
    fun notificationReopensItsChatAfterSlowNeighborLoading() =
        notificationJourney(slowNeighbor = true)

    private fun notificationJourney(slowNeighbor: Boolean = false) =
        withChats(slowNeighbor = slowNeighbor) {
            open("Chat récent")
            history.performTouchInput { swipeLeft() }
            waitForChat("Chat intermédiaire")
            compose.runOnIdle { incomingChat = "35bcbcf2-6d5f-5c5e-955f-b5256afbdffc" }
            waitForChat("Chat récent")
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithTag("fil").assertExists()
        }

    @Test
    fun singleAndNewConversationsDoNotNavigate() =
        withChats(single = true) {
            open("Chat récent")
            history.performTouchInput {
                swipeLeft()
                swipeRight()
            }
            title("Chat récent").assertExists()
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            history.performTouchInput {
                swipeLeft()
                swipeRight()
            }
            title("Nouvelle conversation").assertExists()
        }

    private fun title(name: String) =
        compose.onNodeWithContentDescription("Titre de la conversation : $name")

    private fun waitForChat(name: String) {
        compose.waitUntil(10000) {
            compose
                .onAllNodesWithContentDescription("Titre de la conversation : $name")
                .fetchSemanticsNodes()
                .isNotEmpty() &&
                compose
                    .onAllNodesWithTag("conversation-history")
                    .fetchSemanticsNodes()
                    .singleOrNull()
                    ?.config
                    ?.getOrNull(SemanticsProperties.VerticalScrollAxisRange)
                    ?.value()
                    ?.let { it > 0f } == true &&
                // History can be ready before the Fil's activity response supplies the
                // pager's neighbors. Swiping a one-page pager is intentionally a no-op.
                compose
                    .onAllNodesWithTag("conversation-pager")
                    .fetchSemanticsNodes()
                    .singleOrNull()
                    ?.config
                    ?.getOrNull(SemanticsProperties.CollectionInfo)
                    ?.columnCount == expectedPages
        }
        compose.waitForIdle()
    }

    private fun open(name: String) {
        compose.openRecentFilSection()
        compose.waitUntil(10000) {
            compose.onAllNodesWithText(name).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText(name).performClick()
        waitForChat(name)
    }

    protected fun withRunningChat(test: () -> Unit) =
        withChats(single = true, running = true) {
            open("Chat récent")
            test()
        }

    private fun withChats(
        single: Boolean = false,
        sideAnswer: Boolean = false,
        canAskSideQuestion: Boolean = false,
        paginated: Boolean = false,
        slowNeighbor: Boolean = false,
        running: Boolean = false,
        test: () -> Unit,
    ) {
        MockWebServer().use { server ->
            val agent =
                Agent(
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
                    id = MAIN_AGENT_ID,
                    name = "Agent principal",
                )
            val chats =
                if (single)
                    listOf(
                        Chat(
                            id = "35bcbcf2-6d5f-5c5e-955f-b5256afbdffc",
                            title = "Chat récent",
                            updatedAt = 300,
                        )
                    )
                else
                    listOf(
                        Chat(
                            id = "7e0552ad-fde3-5785-a37c-8bc7e408e409",
                            title = "Chat ancien",
                            updatedAt = 100,
                        ),
                        Chat(
                            id = "35bcbcf2-6d5f-5c5e-955f-b5256afbdffc",
                            title = "Chat récent",
                            updatedAt = 300,
                        ),
                        Chat(
                            id = "bd8d3a56-d149-50fb-add8-e245382bdd5b",
                            title = "Chat intermédiaire",
                            updatedAt = 200,
                        ),
                    )
            expectedPages = chats.size
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path.orEmpty().substringBefore('?')
                        if (path == "/api/account/telemetry/performance") {
                            telemetryReports.add(request.body.readUtf8())
                            return MockResponse().setResponseCode(204)
                        }
                        if (path.endsWith("/history")) {
                            historyRequests.add(
                                path.substringBeforeLast('/').substringAfterLast('/')
                            )
                            return MockResponse()
                                .setBody(
                                    wireJson.encodeToString(
                                        timelinePage(
                                            events = emptyList(),
                                            history = "v2:swipe:1",
                                            oldest = 1,
                                            hasOlder = false,
                                        )
                                    )
                                )
                        }
                        if (path.endsWith("/stream")) {
                            val chat = chats.find {
                                path == "/api/installations/fixture/api/chats/${it.id}/stream"
                            }
                            val events =
                                if (chat == null) emptyList()
                                else
                                    (if (paginated) 101..103 else 1..30).map {
                                        ChatEvent(
                                            id = it.toLong(),
                                            createdAt = it.toLong(),
                                            type = "item.completed",
                                            text = "",
                                            payload =
                                                kotlinx.serialization.json.JsonObject(
                                                    mapOf(
                                                        "item" to
                                                            buildJsonObject {
                                                                put("id", "answer-$it")
                                                                put("type", "agent_message")
                                                                put(
                                                                    "text",
                                                                    "Réponse **$it** de ${chat.title}. " +
                                                                        "Du contenu sélectionnable pour faire défiler l’historique. "
                                                                            .repeat(
                                                                                if (
                                                                                    running &&
                                                                                        it == 13
                                                                                )
                                                                                    80
                                                                                else 12
                                                                            ),
                                                                )
                                                            }
                                                    )
                                                ),
                                        )
                                    }
                            val detailChat =
                                if (running && chat != null)
                                    chat.copy(
                                        status = "running",
                                        execution =
                                            ConversationExecution(
                                                chatId = chat.id,
                                                status = "running",
                                            ),
                                    )
                                else if (sideAnswer && chat != null)
                                    chat.copy(
                                        canAskSideQuestion = canAskSideQuestion,
                                        sideQuestions =
                                            listOf(
                                                ChatSideQuestion(
                                                    id = "a1b2c3d4-0000-4000-8000-000000000001",
                                                    chatId = chat.id,
                                                    text = "Pourquoi ?",
                                                    itemId = "answer-1",
                                                    provider = "claude",
                                                    status = "answered",
                                                    answer = "Pour vérifier.",
                                                    createdAt = 1,
                                                    settledAt = 2,
                                                )
                                            ),
                                    )
                                else chat
                            val state =
                                if (chat == null) LiveState(chats = chats)
                                else LiveState(chat = detailChat, execution = detailChat?.execution)
                            val batch =
                                timelineBatch(
                                    events,
                                    state,
                                    false,
                                    false,
                                    history = if (paginated) "v2:swipe:1" else null,
                                    oldest = if (paginated) events.firstOrNull()?.id else null,
                                    hasOlder = paginated && chat != null,
                                )
                            val frame =
                                "event: batch\nid: ${events.lastOrNull()?.id ?: 0}\ndata: ${wireJson.encodeToString(batch)}\n\n"
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody(frame + ": keepalive\n\n".repeat(10000))
                                .throttleBody(
                                    frame.toByteArray().size.toLong(),
                                    1,
                                    TimeUnit.SECONDS,
                                )
                                .apply {
                                    if (slowNeighbor && chat?.title == "Chat intermédiaire")
                                        setBodyDelay(750, TimeUnit.MILLISECONDS)
                                }
                        }
                        val body =
                            when (path) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(agent))
                                    )
                                "/api/installations/fixture/api/codex/models",
                                "/api/installations/fixture/api/claude/models" ->
                                    """{"connected":true,"models":[]}"""
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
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
                        return MockResponse().setBody(body)
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    override fun read(origin: String) =
                        "cairn_session=fixture; Path=/; Max-Age=3600"

                    override fun write(origin: String, cookie: String?) = Unit
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = server.url("/").toString(),
                )
            this.vm = vm
            val models = ViewModelStore().apply { put("fixture", vm) }
            val uploadCadence = UploadCadence()
            var mounted by mutableStateOf(true)
            try {
                restoration.setContent {
                    if (mounted) {
                        val state by vm.state.collectAsStateWithLifecycle()
                        CompositionLocalProvider(
                            LocalPerformanceUploadCadence provides uploadCadence
                        ) {
                            CairnTheme {
                                inputMode = LocalInputModeManager.current
                                CairnApp(
                                    vm = vm,
                                    targetChat = incomingChat,
                                    targetCacheScope =
                                        if (state.installation != null) vm.api.cacheScope else "",
                                    consumedTarget = { incomingChat = "" },
                                )
                            }
                        }
                    }
                }
                test()
            } finally {
                compose.runOnIdle { mounted = false }
                compose.waitForIdle()
                compose.runOnIdle { models.clear() }
            }
        }
    }
}
