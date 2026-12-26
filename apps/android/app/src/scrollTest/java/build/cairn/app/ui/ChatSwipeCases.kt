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
import androidx.compose.ui.unit.dp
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

    private val history
        get() = compose.onNodeWithTag("conversation-history")

    private lateinit var vm: CairnViewModel
    private lateinit var inputMode: InputModeManager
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
    fun savedSideAnswersStayAccessibleAfterBrowsingPrompts() =
        withChats(single = true, sideAnswer = true) {
            open("Chat récent")
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose.onNodeWithText("Plein écran").assertDoesNotExist()
            compose.openPanelTab("Messages")
            compose.onNodeWithTag("side-question-button").assertDoesNotExist()
            compose.openPanelTab("Résumé")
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

    private fun switchTo(name: String) {
        compose.onNodeWithContentDescription("Conversations").performClick()
        compose
            .onNode(hasText(name) and hasAnyAncestor(hasTestTag("conversation-list-drawer")))
            .performClick()
        waitForChat(name)
    }

    private fun returnToFil() {
        compose.onNodeWithContentDescription("Conversations").performClick()
        compose.openDrawerTab("Fil")
        compose.waitUntil(10000) {
            compose.onAllNodesWithTag("fil").fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun drawerSelectionPreservesDraftsAndReturnsToFil() = withChats {
        open("Chat récent")
        compose.onNode(hasSetTextAction()).performTextInput("Brouillon récent")
        switchTo("Chat intermédiaire")
        compose.onNode(hasSetTextAction()).performTextInput("Brouillon intermédiaire")
        restoration.emulateSavedInstanceStateRestore()
        waitForChat("Chat intermédiaire")
        compose.onNode(hasSetTextAction() and hasText("Brouillon intermédiaire")).assertExists()
        switchTo("Chat ancien")
        switchTo("Chat intermédiaire")
        compose.onNode(hasSetTextAction() and hasText("Brouillon intermédiaire")).assertExists()
        switchTo("Chat récent")
        compose.onNode(hasSetTextAction() and hasText("Brouillon récent")).assertExists()
        returnToFil()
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
        compose.onNodeWithTag("conversation-list-drawer").assertDoesNotExist()
        compose.onNodeWithTag("conversation-tools-drawer").assertDoesNotExist()
    }

    @Test
    fun wideTableScrollsBackInsideTheWiderDrawerStartArea() {
        // Keep the table wider than the reader even on a tablet.
        val row = (1..14).joinToString("|", prefix = "|", postfix = "|") { "C$it" }
        val separator = "|" + "---|".repeat(14)
        val tableText = "$row\n$separator\n" + "$row\n".repeat(5)

        withChats(single = true, lastReply = tableText) {
            open("Chat récent")
            val table = compose.onNodeWithTag("markdown-table")
            fun scroll() =
                table
                    .fetchSemanticsNode()
                    .config[SemanticsProperties.HorizontalScrollAxisRange]
                    .value()

            table.performTouchInput { swipeLeft() }
            val before = scroll()
            Assert.assertTrue(before > 0f)
            val bounds = table.fetchSemanticsNode().boundsInRoot
            val start = with(compose.density) { 72.dp.toPx() }
            val distance = with(compose.density) { 80.dp.toPx() }
            table.performTouchInput {
                val x = (start - bounds.left).coerceAtLeast(2f)
                swipeRight(startX = x, endX = x + distance)
            }
            compose.onNodeWithTag("conversation-list-drawer").assertDoesNotExist()
            Assert.assertTrue(scroll() < before)
        }
    }

    @Test
    fun tableHeadingsStayBelowTheFloatingHeader() {
        val rows = (1..48).joinToString("\n") { "| T$it | 10:00 |" }
        withChats(single = true, lastReply = "| Train | Départ |\n| --- | --- |\n$rows") {
            open("Chat récent")
            val bottom =
                compose
                    .onNodeWithTag("conversation-header")
                    .fetchSemanticsNode()
                    .boundsInRoot
                    .bottom
            val headings = compose.onAllNodesWithTag("table-heading", useUnmergedTree = true)
            headings.assertCountEquals(2)
            for (heading in headings.fetchSemanticsNodes()) {
                Assert.assertEquals(bottom, heading.boundsInRoot.top, 2f)
            }
        }
    }

    @Test
    fun aRightSwipeFromAnywhereOpensTheListWithoutMovingTheConversation() = withChats {
        open("Chat récent")
        val screenWidth = compose.onRoot().getUnclippedBoundsInRoot().right
        val surface = compose.onNodeWithTag("conversation-surface")
        val initial =
            history.fetchSemanticsNode().config[SemanticsProperties.VerticalScrollAxisRange].value()
        history.performTouchInput { swipeLeft(startX = width * .75f, endX = width * .25f) }
        compose.onNodeWithTag("conversation-tools-drawer").assertDoesNotExist()
        for (start in listOf(.35f, .6f)) {
            history.performTouchInput { swipeRight(startX = width * start, endX = width * .9f) }
            compose.onNodeWithTag("conversation-list-drawer").assertIsDisplayed()
            compose.closeDrawer("conversation-list-drawer")
        }
        surface.performTouchInput { swipeRight(startX = 2f, endX = centerX) }
        val drawer = compose.onNodeWithTag("conversation-list-drawer").assertIsDisplayed()
        Assert.assertTrue(drawer.getUnclippedBoundsInRoot().right < screenWidth)
        compose.closeDrawer("conversation-list-drawer")
        surface.performTouchInput { swipeLeft(startX = right - 2f, endX = centerX) }
        compose.onNodeWithTag("conversation-tools-drawer").assertDoesNotExist()
        compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
        val panel = compose.onNodeWithTag("conversation-tools-drawer").assertIsDisplayed()
        Assert.assertTrue(panel.getUnclippedBoundsInRoot().left.value > 0)
        panel.performTouchInput { swipeRight() }
        compose.onNodeWithTag("conversation-tools-drawer").assertDoesNotExist()
        title("Chat récent").assertExists()
        Assert.assertEquals(
            initial,
            history
                .fetchSemanticsNode()
                .config[SemanticsProperties.VerticalScrollAxisRange]
                .value(),
            1f,
        )
    }

    @Test
    fun aSwipeInTheListClosesItWithoutDeletingAConversation() = withChats {
        open("Chat récent")
        compose.onNodeWithContentDescription("Conversations").performClick()
        val row =
            compose.onNode(
                hasText("Chat intermédiaire") and
                    hasAnyAncestor(hasTestTag("conversation-list-drawer"))
            )
        row.assertIsDisplayed()
            .assert(SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick))
            .performTouchInput { swipeLeft() }
        compose.waitForIdle()
        compose.onNodeWithTag("conversation-list-drawer").assertDoesNotExist()

        compose.onNodeWithContentDescription("Conversations").performClick()
        row.assertIsDisplayed()
        compose.onNodeWithText("Conversation supprimée").assertDoesNotExist()
    }

    @Test
    fun navigationFollowsTheFingerAndSettlesFromTheReleasePosition() = withChats {
        open("Chat récent")
        val surface = compose.onNodeWithTag("conversation-surface")
        val drawer = compose.onNodeWithTag("conversation-list-drawer")
        val start = with(compose.density) { 72.dp.toPx() }
        val step = with(compose.density) { 40.dp.toPx() }

        surface.performTouchInput {
            down(Offset(start, centerY))
            moveBy(Offset(step, 0f))
        }
        fun visibleWidth() = drawer.fetchSemanticsNode().boundsInRoot.right
        Assert.assertEquals(step, visibleWidth(), 2f)
        surface.performTouchInput { moveBy(Offset(step, 0f)) }
        Assert.assertEquals(2 * step, visibleWidth(), 2f)
        surface.performTouchInput { moveBy(Offset(-step, 0f)) }
        Assert.assertEquals(step, visibleWidth(), 2f)
        surface.performTouchInput { up() }
        drawer.assertDoesNotExist()

        surface.performTouchInput {
            down(Offset(start, centerY))
            moveBy(Offset(2 * step, 0f))
            cancel()
        }
        drawer.assertDoesNotExist()
        surface.performTouchInput { swipeRight(startX = start, endX = start + 2 * step) }
        drawer.assertIsDisplayed()
        Assert.assertTrue(visibleWidth() > 2 * step)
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
    fun onlyTheSelectedChatKeepsALiveStream() = withChats {
        open("Chat récent")
        waitForChatStreams("35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
        switchTo("Chat intermédiaire")
        waitForChatStreams("bd8d3a56-d149-50fb-add8-e245382bdd5b")
    }

    @Test
    fun navigationDoesNotFetchHistoryUntilSelected() =
        withChats(paginated = true) {
            open("Chat récent")
            compose.waitUntil(10000) {
                historyRequests.contains("35bcbcf2-6d5f-5c5e-955f-b5256afbdffc")
            }
            Assert.assertFalse(historyRequests.contains("bd8d3a56-d149-50fb-add8-e245382bdd5b"))
            switchTo("Chat intermédiaire")
            compose.waitUntil(10000) {
                historyRequests.contains("bd8d3a56-d149-50fb-add8-e245382bdd5b")
            }
        }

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

    @Test fun notificationReopensItsRequestedChatAfterSwitching() = notificationJourney()

    @Test
    fun notificationReopensItsChatAfterSlowNeighborLoading() =
        notificationJourney(slowNeighbor = true)

    private fun notificationJourney(slowNeighbor: Boolean = false) =
        withChats(slowNeighbor = slowNeighbor) {
            open("Chat récent")
            switchTo("Chat intermédiaire")
            compose.runOnIdle { incomingChat = "35bcbcf2-6d5f-5c5e-955f-b5256afbdffc" }
            waitForChat("Chat récent")
            returnToFil()
            compose.onNodeWithTag("fil").assertExists()
        }

    @Test
    fun singleAndNewConversationsDoNotNavigate() =
        withChats(single = true) {
            open("Chat récent")
            history.performTouchInput {
                swipeLeft(startX = width * .75f, endX = width * .25f)
                swipeRight(startX = width * .4f, endX = width * .75f)
            }
            title("Chat récent").assertExists()
            returnToFil()
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            history.performTouchInput {
                swipeLeft(startX = width * .75f, endX = width * .25f)
                swipeRight(startX = width * .4f, endX = width * .75f)
            }
            title("Nouvelle conversation").assertExists()
            // The new page has no saved history path. Exercise both directions
            // through the drawer after composing the saved chat.
            title("Nouvelle conversation").performClick()
            compose.onNodeWithText("Changer de conversation").performClick()
            compose
                .onNode(
                    hasText("Chat récent") and
                        hasAnyAncestor(hasTestTag("conversation-list-drawer"))
                )
                .performClick()
            waitForChat("Chat récent")
            compose.onNodeWithContentDescription("Conversations").performClick()
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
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
                    ?.let { it > 0f } == true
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
        lastReply: String? = null,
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
                                                                    if (
                                                                        it == 30 &&
                                                                            lastReply != null
                                                                    )
                                                                        lastReply
                                                                    else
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
