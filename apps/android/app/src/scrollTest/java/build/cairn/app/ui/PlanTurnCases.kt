package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.text.AnnotatedString
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.UUID
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

// The generated message inputs require a UUID conversation id.
private const val CHAT = "00000000-0000-4000-8000-0000000000c1"

abstract class PlanTurnCases {
    @get:Rule val compose = createComposeRule()

    private var mountedFixture: Pair<MutableState<Boolean>, ViewModelStore>? = null

    private fun withPlanServer(body: (MockWebServer) -> Unit) {
        val server = MockWebServer()
        try {
            body(server)
        } finally {
            try {
                mountedFixture?.let { (mounted, models) ->
                    try {
                        compose.runOnIdle { mounted.value = false }
                        compose.waitForIdle()
                    } finally {
                        compose.runOnIdle { models.clear() }
                    }
                }
            } finally {
                mountedFixture = null
                server.close()
            }
        }
    }

    @Test
    fun attachmentOnlyPlanRequestKeepsItsIndicator() {
        withPlanServer { server ->
            val chat = Chat(id = CHAT, title = "Plan joint", agentId = MAIN_AGENT_ID)
            val attachment =
                ChatAttachment(
                    id = "00000000-0000-4000-8000-0000000000a1",
                    name = "design.txt",
                    kind = "file",
                )
            val event =
                ChatEvent(
                    id = 1,
                    chatId = CHAT,
                    createdAt = 1789315189000,
                    type = "chat.user",
                    text = "",
                    payload =
                        buildJsonObject {
                            put("messageId", "attachment-plan")
                            put("text", "")
                            put("plan", true)
                            put("attachments", wireJson.encodeToJsonElement(listOf(attachment)))
                        },
                )
            val vm = mountPlanChat(server, chat, listOf(event), CopyOnWriteArrayList())
            try {
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithText("Plan · ", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("design.txt").assertExists()
                compose.onNodeWithText("Plan · ", substring = true).assertExists()
                compose.onNodeWithContentDescription("Message remis").assertIsDisplayed()
                capture("attachment-only-plan")
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun refusedComposerAttachmentKeepsImplementDisabledAndReasonVisible() {
        withPlanServer { server ->
            val calls = CopyOnWriteArrayList<String>()
            val refused =
                RejectedAttachment(
                    "refused-video",
                    "demo.mov",
                    "video/quicktime",
                    "Trop lourd (14,2 Mo > 10 Mo)",
                )
            val chat =
                Chat(
                    id = CHAT,
                    title = "Plan avec pièce refusée",
                    agentId = MAIN_AGENT_ID,
                    execution = ConversationExecution(chatId = CHAT, status = "succeeded"),
                )
            val proposal =
                ChatEvent(
                    id = 1,
                    chatId = CHAT,
                    createdAt = 1789315189000,
                    type = "item.completed",
                    text = "",
                    payload =
                        buildJsonObject {
                            put(
                                "item",
                                buildJsonObject {
                                    put("id", "reviewed-plan")
                                    put("type", "proposed_plan")
                                    put("text", "Proposition à examiner")
                                    put("request_id", "request-a")
                                },
                            )
                        },
                )
            val vm =
                mountPlanChat(
                    server,
                    chat,
                    listOf(proposal),
                    calls,
                    savedDraft = ChatDraft(rejected = listOf(refused)),
                )
            try {
                compose.waitUntil(20000) {
                    compose.onAllNodesWithTag("implement-plan").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("implement-plan").assertIsNotEnabled()
                compose
                    .onNodeWithContentDescription(
                        "${refused.name} refusé : ${refused.reason}",
                        substring = true,
                    )
                    .assertExists()
                assertTrue(calls.isEmpty())
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun planRequestsShowTheirBadgeAndImplementingTheProposedPlanSendsAnOrdinaryMessage() =
        approvalJourney(false)

    @Test
    fun staleImplementationApprovalReportsTheConflictAndKeepsTheComposerEmpty() =
        approvalJourney(true)

    @Test
    fun completedProposalAfterSteeringUsesTheFinalSourceInItsHttpApproval() =
        approvalJourney(false, steeringBeforeCompletion = true)

    private fun approvalJourney(staleApproval: Boolean, steeringBeforeCompletion: Boolean = false) {
        withPlanServer { server ->
            val streamRequests = AtomicInteger()
            val approvalResponse = CountDownLatch(1)
            val calls = CopyOnWriteArrayList<String>()
            val chat =
                Chat(
                    id = CHAT,
                    title = "Composeur",
                    revision = "reviewed-revision",
                    agentId = MAIN_AGENT_ID,
                    agentName = "Agent principal",
                    execution =
                        ConversationExecution(
                            chatId = CHAT,
                            status = "succeeded",
                            snapshot =
                                Snapshot(
                                    task =
                                        build.cairn.contracts.ConversationTaskSnapshot(
                                            agentId = MAIN_AGENT_ID,
                                            id = "00000000-0000-4000-8000-000000000000",
                                            name = "Composeur",
                                            prompt = "",
                                        ),
                                    agent = newAgent().copy(provider = "claude"),
                                ),
                            chatExecution = ChatExecution(messageId = "plan-request", plan = true),
                        ),
                )
            fun proposalEvent(eventId: Long, kind: String) =
                ChatEvent(
                    id = eventId,
                    chatId = CHAT,
                    createdAt = 1789315189000 + eventId * 1000,
                    type = kind,
                    text = "",
                    payload =
                        buildJsonObject {
                            put(
                                "item",
                                buildJsonObject {
                                    put("id", "exit-plan-tool")
                                    put("type", "proposed_plan")
                                    put("text", "1. Lire le composeur\n2. Ajouter le bouton Plan")
                                    if (kind == "item.completed")
                                        put(
                                            "request_id",
                                            if (steeringBeforeCompletion) "clarification"
                                            else "plan-request",
                                        )
                                    if (kind == "item.completed") put("status", "completed")
                                },
                            )
                        },
                )
            val completedSource = if (steeringBeforeCompletion) 5L else 4L
            val events =
                listOfNotNull(
                    ChatEvent(
                        id = 1,
                        createdAt = 1789315189000,
                        type = "chat.user",
                        text = "Planifie le nouveau composeur",
                        payload =
                            buildJsonObject {
                                put("text", "Planifie le nouveau composeur")
                                put("messageId", "plan-request")
                                put("plan", true)
                            },
                    ),
                    ChatEvent(id = 2, createdAt = 1789315190000, type = "turn.started", text = ""),
                    proposalEvent(3, "item.started"),
                    if (steeringBeforeCompletion)
                        ChatEvent(
                            id = 4,
                            chatId = CHAT,
                            createdAt = 1789315192500,
                            type = "chat.user",
                            text = "Clarifie aussi les tests",
                            payload =
                                buildJsonObject {
                                    put("text", "Clarifie aussi les tests")
                                    put("messageId", "clarification")
                                    put("plan", true)
                                },
                        )
                    else null,
                    proposalEvent(completedSource, "item.completed"),
                    ChatEvent(
                        id = completedSource + 1,
                        createdAt = 1789315195000,
                        type = "turn.completed",
                        text = "",
                    ),
                )
            val vm =
                mountPlanChat(
                    server,
                    chat,
                    events,
                    calls,
                    rejectApproval = staleApproval,
                    streamRequests = streamRequests,
                    approvalResponse = approvalResponse,
                )
            compose.waitUntil(20000) {
                compose.onAllNodesWithTag("proposed-plan").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Plan proposé").assertExists()
            compose
                .onAllNodesWithText("Plan · ", substring = true)
                .assertCountEquals(if (steeringBeforeCompletion) 2 else 1)
            capture("plan-turn")

            // An idle proposal can be explicitly implemented as an ordinary message.
            val initialStreams = streamRequests.get()
            try {
                compose.onNodeWithTag("implement-plan").assertIsEnabled().performClick()
                compose.waitUntil(20000) { calls.size == 1 }
                // Request arrival is not acceptance. Hold the HTTP response to make that
                // distinction deterministic: the composer remains busy until it arrives.
                assertTrue(vm.state.value.busy)
                compose.onNodeWithTag("plan-toggle").assertIsNotEnabled()
            } finally {
                approvalResponse.countDown()
            }
            compose.waitUntil(20000) {
                // Deliver the response continuation on Robolectric's main looper too;
                // polling only StateFlow leaves that continuation queued.
                compose.waitForIdle()
                !vm.state.value.busy
            }
            val implementing = wireJson.parseToJsonElement(calls[0]).jsonObject
            assertEquals(false, implementing["plan"]?.jsonPrimitive?.boolean)
            val approval = implementing["planApproval"]!!.jsonObject
            assertEquals("reviewed-revision", approval["revision"]!!.jsonPrimitive.content)
            assertEquals("$CHAT:$completedSource", approval["sourceId"]!!.jsonPrimitive.content)
            assertEquals(
                "Implémente le plan que tu as proposé.",
                implementing["text"]?.jsonPrimitive?.content,
            )
            compose.onNodeWithTag("plan-toggle").assertIsNotSelected()
            if (staleApproval) {
                compose.waitUntil(20000) { streamRequests.get() > initialStreams }
                compose.waitUntil(20000) {
                    vm.state.value.error?.contains("proposed plan changed") == true
                }
                compose
                    .onNode(hasSetTextAction())
                    .assert(
                        SemanticsMatcher.expectValue(
                            SemanticsProperties.EditableText,
                            AnnotatedString(""),
                        )
                    )
                assertEquals(1, calls.size)
                vm.api.closeStreams()
                return@withPlanServer
            }

            // A later explicit question can still be queued as a protected plan turn.
            compose.onNodeWithTag("plan-toggle").assertIsEnabled().performClick()
            compose.onNodeWithTag("plan-toggle").assertIsSelected()
            compose.onNode(hasSetTextAction()).performTextInput("Et pour les tests ?")
            // Text input can precede recomposition of the enabled send action on a device.
            compose.waitUntil(20_000) {
                compose
                    .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithTag("conversation-send").assertIsEnabled().performClick()
            compose.waitUntil(20000) { calls.size == 2 }
            val question = wireJson.parseToJsonElement(calls[1]).jsonObject
            assertEquals(true, question["plan"]?.jsonPrimitive?.boolean)
            assertEquals("Et pour les tests ?", question["text"]?.jsonPrimitive?.content)
            vm.api.closeStreams()
        }
    }

    @Test
    fun savedPlanIntentCannotBecomeOrdinaryWithOpencode() {
        withPlanServer { server ->
            val calls = CopyOnWriteArrayList<String>()
            val initialSnapshot = CountDownLatch(1)
            val chat =
                Chat(
                    id = CHAT,
                    title = "Intention Plan",
                    agentId = MAIN_AGENT_ID,
                    agentName = "Agent principal",
                    execution =
                        ConversationExecution(
                            chatId = CHAT,
                            status = "succeeded",
                            snapshot =
                                Snapshot(
                                    task =
                                        build.cairn.contracts.ConversationTaskSnapshot(
                                            agentId = MAIN_AGENT_ID,
                                            id = "00000000-0000-4000-8000-000000000000",
                                            name = "Intention Plan",
                                            prompt = "",
                                        ),
                                    agent = newAgent().copy(provider = "opencode"),
                                ),
                            chatExecution = ChatExecution(messageId = "ordinary-before-plan"),
                        ),
                )
            val vm =
                mountPlanChat(
                    server,
                    chat,
                    emptyList(),
                    calls,
                    ChatDraft(text = "Examiner sans modifier", provider = "opencode", plan = true),
                    initialSnapshot,
                )
            try {
                compose.waitUntil(20_000) {
                    compose.onAllNodesWithTag("plan-toggle").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("plan-toggle").assertIsSelected().assertIsEnabled()
                compose.onNodeWithTag("plan-unavailable").assertIsDisplayed()
                compose.onNodeWithContentDescription("Envoyer").assertIsNotEnabled()
                assertTrue(calls.isEmpty())

                fun chooseCodingAgent(name: String) {
                    val enabledTile = hasText(name) and isSelectable() and isEnabled()
                    compose.waitUntil(20_000) {
                        compose.onAllNodes(enabledTile).fetchSemanticsNodes().isNotEmpty()
                    }
                    compose.onNode(enabledTile).performClick()
                }

                compose.onNodeWithTag("model-picker").performClick()
                chooseCodingAgent("Codex")
                compose.onNodeWithText("Terminé").performClick()
                compose.waitUntil(20_000) {
                    compose
                        .onAllNodesWithTag("model-settings-sheet")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                compose.onNodeWithTag("plan-toggle").assertIsSelected()
                // The composer appears before its initial chat snapshot. Even a compatible
                // provider cannot send until the live conversation has loaded.
                compose.onNodeWithTag("conversation-send").assertIsNotEnabled()
                initialSnapshot.countDown()
                compose.waitUntil(20_000) {
                    compose
                        .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithTag("conversation-send").assertIsEnabled().performClick()
                compose.waitUntil(20_000) { calls.isNotEmpty() || vm.state.value.error != null }
                assertNull(
                    "Submission failed: ${vm.state.value.error}; calls=$calls",
                    vm.state.value.error,
                )
                assertEquals(1, calls.size)
                compose.waitUntil(20_000) {
                    compose.onAllNodesWithTag("conversation-send").fetchSemanticsNodes()
                    !vm.state.value.busy
                }
                val planned = wireJson.parseToJsonElement(calls[0]).jsonObject
                assertEquals(true, planned["plan"]?.jsonPrimitive?.boolean)
                assertEquals("codex", planned["provider"]?.jsonPrimitive?.content)

                compose.onNode(hasSetTextAction()).performTextInput("Demande ordinaire explicite")
                compose.onNodeWithTag("model-picker").performClick()
                chooseCodingAgent("OpenCode")
                compose.onNodeWithText("Terminé").performClick()
                compose.waitUntil(20_000) {
                    compose
                        .onAllNodesWithTag("model-settings-sheet")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                compose.onNodeWithTag("plan-toggle").assertIsSelected()
                compose.onNodeWithContentDescription("Envoyer").assertIsNotEnabled()
                assertEquals(1, calls.size)
                compose.onNodeWithTag("plan-toggle").performClick()
                compose.onNodeWithTag("plan-toggle").assertIsNotSelected()
                compose.onNodeWithTag("conversation-send").assertIsEnabled().performClick()
                compose.waitUntil(20_000) { calls.size == 2 }
                val ordinary = wireJson.parseToJsonElement(calls[1]).jsonObject
                assertEquals(false, ordinary["plan"]?.jsonPrimitive?.boolean)
                assertEquals("opencode", ordinary["provider"]?.jsonPrimitive?.content)
            } finally {
                initialSnapshot.countDown()
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun queuedPlanRevisionCannotApproveThePrecedingProposal() {
        pendingRevisionCannotImplement("queued")
    }

    @Test
    fun sendingPlanRevisionCannotApproveThePrecedingProposal() {
        pendingRevisionCannotImplement("sending")
    }

    @Test
    fun unfinishedPlanTurnCannotApproveALaterProposal() {
        pendingRevisionCannotImplement(null, "running")
    }

    @Test
    fun completedReceiptReplayCannotReviveAnApproachInvalidatedByClarification() {
        withPlanServer { server ->
            val calls = CopyOnWriteArrayList<String>()
            val chat =
                Chat(
                    id = CHAT,
                    title = "Reprise du plan",
                    agentId = MAIN_AGENT_ID,
                    execution = ConversationExecution(chatId = CHAT, status = "succeeded"),
                )
            fun proposal(id: Long) =
                ChatEvent(
                    id = id,
                    chatId = CHAT,
                    createdAt = id,
                    type = "item.completed",
                    text = "",
                    payload =
                        buildJsonObject {
                            put(
                                "item",
                                buildJsonObject {
                                    put("id", "approach-a")
                                    put("type", "proposed_plan")
                                    put("text", "Proposition avant clarification")
                                    put("request_id", "request-a")
                                },
                            )
                        },
                )
            val clarification =
                ChatEvent(
                    id = 5,
                    chatId = CHAT,
                    createdAt = 5,
                    type = "chat.user",
                    text = "Clarifie le plan",
                    payload =
                        buildJsonObject {
                            put("messageId", "request-b")
                            put("text", "Clarifie le plan")
                        },
                )
            val initial =
                clarification.copy(
                    id = 1,
                    createdAt = 1,
                    text = "Prépare le plan",
                    payload =
                        buildJsonObject {
                            put("messageId", "request-a")
                            put("text", "Prépare le plan")
                        },
                )
            fun boundary(id: Long, type: String) =
                ChatEvent(id = id, chatId = CHAT, createdAt = id, type = type, text = "")
            val vm =
                mountPlanChat(
                    server,
                    chat,
                    listOf(
                        initial,
                        boundary(2, "turn.started"),
                        proposal(3),
                        boundary(4, "turn.completed"),
                        clarification,
                        proposal(6),
                    ),
                    calls,
                )
            try {
                compose.waitUntil(20000) {
                    compose.onAllNodesWithTag("proposed-plan").fetchSemanticsNodes().isNotEmpty()
                }
                // Markdown renders through its native wrapper, not a Compose Text node.
                compose.onAllNodesWithTag("proposed-plan").assertCountEquals(1)
                compose.onNodeWithText("Plan proposé").assertExists()
                compose.onAllNodesWithTag("implement-plan").assertCountEquals(0)
                assertTrue(calls.isEmpty())
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    private fun pendingRevisionCannotImplement(status: String?, runStatus: String = "succeeded") {
        withPlanServer { server ->
            val calls = CopyOnWriteArrayList<String>()
            val chat =
                Chat(
                    id = CHAT,
                    title = "Révision du plan",
                    agentId = MAIN_AGENT_ID,
                    paused = status == "queued",
                    execution = ConversationExecution(chatId = CHAT, status = runStatus),
                    messages =
                        if (status == null) emptyList()
                        else
                            listOf(
                                ChatMessage(
                                    id = "revision",
                                    chatId = CHAT,
                                    text = "Révise la proposition",
                                    plan = true,
                                    status = status,
                                    createdAt = 1789315193000,
                                )
                            ),
                )
            val events =
                listOf(
                    ChatEvent(
                        id = 1,
                        chatId = CHAT,
                        createdAt = 1789315191000,
                        type = "item.completed",
                        text = "",
                        payload =
                            buildJsonObject {
                                put(
                                    "item",
                                    buildJsonObject {
                                        put("id", "original-plan")
                                        put("type", "proposed_plan")
                                        put("text", "Proposition initiale")
                                        put("request_id", "request-a")
                                    },
                                )
                            },
                    ),
                    ChatEvent(
                        id = 2,
                        chatId = CHAT,
                        createdAt = 1789315192000,
                        type = "turn.completed",
                        text = "",
                    ),
                )
            val vm = mountPlanChat(server, chat, events, calls)
            try {
                compose.waitUntil(20000) {
                    compose.onAllNodesWithTag("implement-plan").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("implement-plan").assertIsNotEnabled()
                val pending = compose.onNodeWithText("En attente")
                if (status == "sending") {
                    pending.assertIsDisplayed()
                    compose.onNodeWithText("Plan · ", substring = true).assertIsDisplayed()
                    compose.onNodeWithContentDescription("Message remis").assertDoesNotExist()
                    capture("sending-plan")
                } else pending.assertDoesNotExist()
                assertTrue(calls.isEmpty())
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    @Test
    fun disabledInstallationHidesPlanAndBlocksARestoredPlanDraftUntilExplicitlyCleared() =
        withPlanServer { server ->
            val calls = CopyOnWriteArrayList<String>()
            val chat = Chat(id = CHAT, agentId = MAIN_AGENT_ID, title = "Plan désactivé")
            val vm =
                mountPlanChat(
                    server,
                    chat,
                    emptyList(),
                    calls,
                    savedDraft = ChatDraft(text = "Examiner sans modifier", plan = true),
                    planEnabled = false,
                )
            try {
                compose.waitUntil(20000) {
                    compose.onAllNodesWithTag("plan-unavailable").fetchSemanticsNodes().isNotEmpty()
                }
                compose
                    .onNodeWithTag("plan-unavailable")
                    .assertTextContains("Plan est désactivé", substring = true)
                compose.onNodeWithTag("conversation-send").assertIsNotEnabled()
                assertTrue(calls.isEmpty())
                compose.onNodeWithTag("plan-toggle").assertIsSelected().performClick()
                compose.onNodeWithTag("plan-toggle").assertDoesNotExist()
                compose.waitUntil(20_000) {
                    compose
                        .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithTag("conversation-send").assertIsEnabled().performClick()
                compose.waitUntil(20000) { calls.size == 1 }
                assertEquals(
                    false,
                    wireJson
                        .parseToJsonElement(calls[0])
                        .jsonObject["plan"]
                        ?.jsonPrimitive
                        ?.boolean,
                )
            } finally {
                vm.api.closeStreams()
            }
        }

    @Test
    fun disabledInstallationStillSavesEditsToAcceptedQueuedPlanMessages() =
        withPlanServer { server ->
            val calls = CopyOnWriteArrayList<String>()
            val messageId = UUID.randomUUID().toString()
            val chat =
                Chat(
                    id = CHAT,
                    agentId = MAIN_AGENT_ID,
                    title = "Plan accepté",
                    paused = true,
                    messages =
                        listOf(
                            ChatMessage(
                                id = messageId,
                                text = "Plan accepté",
                                plan = true,
                                status = "queued",
                            )
                        ),
                )
            val vm =
                mountPlanChat(
                    server,
                    chat,
                    emptyList(),
                    calls,
                    savedDraft = ChatDraft(text = "Plan précisé", plan = true, editing = messageId),
                    planEnabled = false,
                )
            try {
                compose.waitUntil(20_000) {
                    compose
                        .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithTag("plan-toggle").assertIsSelected()
                compose.onNodeWithTag("conversation-send").performClick()
                compose.waitUntil(20_000) { calls.size == 1 }
                val input = wireJson.parseToJsonElement(calls[0]).jsonObject
                assertEquals(true, input["plan"]?.jsonPrimitive?.boolean)
                assertEquals("Plan précisé", input["text"]?.jsonPrimitive?.content)
            } finally {
                vm.api.closeStreams()
            }
        }

    private fun mountPlanChat(
        server: MockWebServer,
        chat: Chat,
        events: List<ChatEvent>,
        calls: CopyOnWriteArrayList<String>,
        savedDraft: ChatDraft? = null,
        initialSnapshot: CountDownLatch? = null,
        rejectApproval: Boolean = false,
        planEnabled: Boolean = true,
        streamRequests: AtomicInteger? = null,
        approvalResponse: CountDownLatch? = null,
    ): CairnViewModel {
        val cards =
            events
                .filter { it.type == "chat.user" }
                .map { event ->
                    val payload = event.payload
                    val attachments =
                        payload
                            ?.get("attachments")
                            ?.let {
                                wireJson.decodeFromJsonElement<List<ChatAttachment>>(it)
                            }
                            .orEmpty()
                    build.cairn.contracts.TimelineChange.A(
                        TimelineCard(
                            id = "user:${event.id}",
                            chatId = CHAT,
                            position = event.id,
                            revision = event.id,
                            source = event.id,
                            turn = 0,
                            attempt = 0,
                            createdAt = event.createdAt,
                            updatedAt = event.createdAt,
                            content =
                                build.cairn.contracts.TimelineContent.A(
                                    text = payload?.string("text") ?: event.text,
                                    messageId = payload?.string("messageId"),
                                    plan = payload?.get("plan")?.jsonPrimitive?.booleanOrNull,
                                    attachments = attachments,
                                    sentAt = event.createdAt,
                                ),
                        )
                    )
                }
        val markers = events.map { event ->
            if (event.type == "chat.user") event.copy(text = "", payload = null, timeline = true)
            else event
        }
        val batch =
            wireJson.encodeToString(
                LiveBatch(
                    markers,
                    LiveState(chat = chat, planTurnsEnabled = planEnabled),
                    true,
                    false,
                    entries = cards,
                )
            )
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val path = request.path!!.substringBefore('?')
                    if (path == "/api/installations/fixture/api/chats/$CHAT/stream") {
                        streamRequests?.incrementAndGet()
                        check(initialSnapshot?.await(20, TimeUnit.SECONDS) != false)
                        val initial =
                            "event: batch\nid: ${events.maxOfOrNull { it.id } ?: 0L}\ndata: $batch\n\n"
                        return MockResponse()
                            .setHeader("Content-Type", "text/event-stream")
                            .setBody(initial + ": keepalive\n".repeat(100_000))
                            .throttleBody(
                                initial.toByteArray().size.toLong(),
                                250,
                                TimeUnit.MILLISECONDS,
                            )
                    }
                    if (
                        path == "/api/installations/fixture/api/chats/$CHAT/messages" ||
                            (request.method == "PUT" &&
                                path.startsWith(
                                    "/api/installations/fixture/api/chats/$CHAT/messages/"
                                ))
                    ) {
                        val sent = request.body.readUtf8()
                        calls += sent
                        check(approvalResponse?.await(20, TimeUnit.SECONDS) != false)
                        if (rejectApproval)
                            return MockResponse()
                                .setResponseCode(409)
                                .setHeader("Content-Type", "application/json")
                                .setBody(
                                    """{"error":"The proposed plan changed. Refresh the conversation and review it before implementing."}"""
                                )
                        // The accepted message echoes its id, like the installation.
                        val id = wireJson.parseToJsonElement(sent).jsonObject["id"]
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(buildJsonObject { put("id", id!!) }.toString())
                    }
                    val body =
                        when (path) {
                            "/api/account/session" -> beaconAccountFixture()
                            "/api/installations" -> beaconInstallationsFixture()
                            "/api/installations/fixture/api/agents" ->
                                wireJson.encodeToString(
                                    build.cairn.contracts.ListAgentsOutput(
                                        listOf(
                                            newAgent()
                                                .copy(
                                                    id = MAIN_AGENT_ID,
                                                    name = "Agent principal",
                                                    provider =
                                                        chat.execution?.snapshot?.agent?.provider
                                                            ?: "claude",
                                                )
                                        )
                                    )
                                )
                            "/api/installations/fixture/api/chats/$CHAT" ->
                                wireJson.encodeToString(chat)
                            "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
                            "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                            "/api/installations/fixture/api/overview" -> "{}"
                            else ->
                                if (
                                    path.endsWith("/models") || path.endsWith("/model-availability")
                                )
                                    """{"connected":true,"models":[]}"""
                                else "[]"
                        }
                    return MockResponse()
                        .setHeader("Content-Type", "application/json")
                        .setBody(body)
                }
            }
        server.start()
        val vm =
            CairnViewModel(
                ApplicationProvider.getApplicationContext<Application>(),
                PlanVault().apply {
                    write(
                        server.url("/").toString(),
                        "cairn_session=fixture; Path=/; Max-Age=3600",
                    )
                },
                beaconOrigin = "",
            )
        val connected = mutableStateOf(false)
        val mounted = mutableStateOf(true)
        val models = ViewModelStore().apply { put("plan-fixture", vm) }
        check(mountedFixture == null)
        mountedFixture = mounted to models
        compose.setContent {
            if (mounted.value) {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready && !it.busy }
                    vm.connect(server.url("/").toString())
                    if (savedDraft != null) vm.chatDrafts[CHAT] = savedDraft
                    connected.value = true
                }
                CairnTheme(preference = "system") {
                    if (state.session.authenticated && connected.value)
                        Surface(
                            Modifier.fillMaxSize(),
                            color = MaterialTheme.colorScheme.background,
                        ) {
                            Box(Modifier.safeDrawingPadding()) {
                                ChatScreen(
                                    vm,
                                    state,
                                    CHAT,
                                    openChat = {},
                                    back = {},
                                )
                            }
                        }
                }
            }
        }
        return vm
    }

    protected open fun capture(name: String) {}
}

private class PlanVault : SessionVault {
    private val values = mutableMapOf<String, String>()

    override fun read(origin: String) = values[origin]

    override fun write(origin: String, cookie: String?) {
        if (cookie == null) values.remove(origin) else values[origin] = cookie
    }
}
