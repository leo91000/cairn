package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusManager
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule

abstract class ChatJourneyCases {
    @get:Rule val compose = createComposeRule()

    @org.junit.Before
    fun initializeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.initializeTestWorkManager(
            ApplicationProvider.getApplicationContext<Application>(),
            androidx.work.Configuration.Builder()
                .setExecutor(androidx.work.testing.SynchronousExecutor())
                .build(),
        )
    }

    @org.junit.After
    fun closeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    protected fun exercise(
        sharingOnly: Boolean,
        reopenDraftFromRail: Boolean = false,
        inlineMedia: Boolean = false,
    ) {
        MockWebServer().use { server ->
            val chatId = "00000000-0000-4000-8000-000000000088"
            val calls = CopyOnWriteArrayList<Triple<String, String, String>>()
            // The next answers about the link that are lost, though the server acted.
            val lostShareAnswers = java.util.concurrent.atomic.AtomicInteger()
            fun shareConversation() {
                lostShareAnswers.set(1)
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithText("Partager").performClick()

                val inSharingDialog = hasAnyAncestor(isDialog())
                // A link that could not be read is not taken for none.
                waitText("Réessayer")
                compose.onNodeWithText("Réponse perdue").assertExists()
                compose.onNodeWithText("Créer le lien").assertDoesNotExist()
                compose.onNodeWithText("Réessayer").performScrollTo().performClick()
                val create = hasText("Créer le lien") and isEnabled() and inSharingDialog
                compose.waitUntil(10000) {
                    compose.onAllNodes(create).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("1 jour").assertIsSelected()
                screenshot("conversation-sharing-new", dialog = true)
                compose.onNodeWithText("Autre").performScrollTo().performClick()
                val hours = compose.onNodeWithTag("share-hours")
                hours.performScrollTo().performTextReplacement("721")
                compose.onNodeWithText("Créer le lien").assertIsNotEnabled()
                hours.performTextReplacement("72")
                compose.onNode(create).performScrollTo().performClick()
                waitText("https://example.test/conversations/fixture-link")
                val shareBody =
                    calls.last { it.first == "PUT" && it.second.endsWith("/share") }.third
                assertEquals(
                    72,
                    wireJson
                        .parseToJsonElement(shareBody)
                        .jsonObject["expiresInHours"]
                        ?.jsonPrimitive
                        ?.int,
                )
                screenshot("conversation-sharing", dialog = true)
                // A lost answer leaves the link as the installation has it.
                lostShareAnswers.set(1)
                compose.onNodeWithText("Révoquer le lien").performScrollTo().performClick()
                waitText("Réponse perdue")
                waitText("Créer le lien")
                compose
                    .onNodeWithText("https://example.test/conversations/fixture-link")
                    .assertDoesNotExist()
                compose.onNode(create).performScrollTo().performClick()
                waitText("https://example.test/conversations/fixture-link")
                compose.onNodeWithText("Révoquer le lien").performScrollTo().performClick()
                waitText("Le lien ne fonctionne plus.")
                compose.onNodeWithText("Réponse perdue").assertDoesNotExist()
                waitText("Créer le lien")
                compose
                    .onNodeWithText("https://example.test/conversations/fixture-link")
                    .assertDoesNotExist()
                assertTrue(calls.any { it.first == "DELETE" && it.second.endsWith("/share") })
            }
            var shared = false
            var answered = false
            var edited = false
            val question =
                questionFixture(
                    "question",
                    chatId,
                    blocking = true,
                    fields =
                        listOf(
                            fieldFixture(
                                "scope",
                                "Quelle portée pour la revue ?",
                                options =
                                    listOf(
                                        optionFixture(
                                            "Application entière",
                                            "Inclure le client Android et le serveur",
                                            id = "application",
                                        )
                                    ),
                            )
                        ),
                )
            val artifact =
                Deliverable(
                    id = "report-v2",
                    chatId = chatId,
                    key = "report",
                    version = 2,
                    title = "Compte rendu",
                    name = "rapport.md",
                    group = "Revue",
                    kind = "markdown",
                    mediaType = "text/markdown",
                    size = 140,
                    createdAt = 1789315200000,
                    excerpt = "La revue du projet est terminée.",
                )
            val picture =
                Deliverable(
                    id = "image",
                    chatId = chatId,
                    key = "image",
                    version = 1,
                    title = "Aperçu du projet",
                    name = "projet.png",
                    group = "Revue",
                    kind = "image",
                    mediaType = "image/png",
                    previewStatus = "ready",
                    createdAt = 1789315200001,
                )
            val failedClip =
                Deliverable(
                    id = "clip",
                    chatId = chatId,
                    key = "clip",
                    kind = "video",
                    name = "clip.mp4",
                    mediaType = "video/mp4",
                    previewStatus = "unavailable",
                )
            val pictureBytes =
                java.io
                    .ByteArrayOutputStream()
                    .also { output ->
                        val bitmap =
                            android.graphics.Bitmap.createBitmap(
                                600,
                                360,
                                android.graphics.Bitmap.Config.ARGB_8888,
                            )
                        val canvas = android.graphics.Canvas(bitmap)
                        canvas.drawColor(android.graphics.Color.rgb(69, 69, 239))
                        val paint =
                            android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
                                color = android.graphics.Color.WHITE
                                textSize = 48f
                            }
                        canvas.drawText("Cairn · Android", 48f, 110f, paint)
                        paint.alpha = 100
                        canvas.drawRoundRect(48f, 165f, 552f, 210f, 16f, 16f, paint)
                        canvas.drawRoundRect(48f, 235f, 380f, 280f, 16f, 16f, paint)
                        bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, output)
                        bitmap.recycle()
                    }
                    .toByteArray()
            val event =
                ChatEvent(
                    id = 1,
                    createdAt = 1789315200000,
                    type = "item.completed",
                    text = "",
                    payload =
                        kotlinx.serialization.json.JsonObject(
                            mapOf(
                                "item" to
                                    buildJsonObject {
                                        put("id", "answer")
                                        put("type", "agent_message")
                                        put(
                                            "text",
                                            if (inlineMedia)
                                                "Voici la capture.\n\n![Démo](artifact:clip)\n\n![Vue mobile](artifact:image)\n\n![Autre](artifact:foreign)\n\n![Invalide](artifact:../image)"
                                            else
                                                "J’ai terminé la **revue du projet**. Les changements sont cohérents et les vérifications passent.\n\nLes points essentiels :\n- Une conversation plus lisible\n- Les fichiers regroupés au même endroit\n\n[Ouvrir le compte rendu](/api/installations/fixture/api/chats/$chatId/artifacts/report-v2).",
                                        )
                                    }
                            )
                        ),
                )
            // The first transcript card must acknowledge the submitted message. Otherwise
            // the pending copy stays in the history and changes the scroll position.
            fun firstMessage(): ChatEvent? {
                val request =
                    calls.firstOrNull { it.first == "POST" && it.second.endsWith("/messages") }
                        ?: return null
                val sent = wireJson.parseToJsonElement(request.third).jsonObject
                return ChatEvent(
                    id = 9,
                    createdAt = 1789315189000,
                    type = "chat.user",
                    text = sent.getValue("text").jsonPrimitive.content,
                    payload = buildJsonObject { put("messageId", sent.getValue("id")) },
                )
            }

            fun stream(state: LiveState, events: List<ChatEvent> = emptyList()): MockResponse {
                val body =
                    "event: batch\nid: ${events.lastOrNull()?.id ?: 0}\ndata: ${wireJson.encodeToString(timelineBatch(events,state,false,false))}\n\n"
                return MockResponse()
                    .setHeader("Content-Type", "text/event-stream")
                    // EOF would put the reconnect notice over the command row during the click.
                    // Keep the stream live after the initial batch, as in UnifiedHeaderCases.
                    .setBody(body + ": keepalive\n\n".repeat(100_000))
                    .throttleBody(
                        body.toByteArray().size.toLong(),
                        1,
                        java.util.concurrent.TimeUnit.SECONDS,
                    )
            }
            val summarizedCommand =
                ChatEvent(
                    id = 12,
                    createdAt = 1789315190200,
                    type = "item.completed",
                    text = "",
                    chatId = chatId,
                    payload =
                        kotlinx.serialization.json.JsonObject(
                            mapOf(
                                "item" to
                                    buildJsonObject {
                                        put("id", "command-1")
                                        put("type", "command_execution")
                                        put("command", "git status --short")
                                        put("status", "completed")
                                        put("output_tail", "Workspace clean")
                                        put("output_bytes", 15)
                                        put("started_at", 1789315190100)
                                        put("detail_omitted", true)
                                    }
                            )
                        ),
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path.orEmpty().substringBefore('?')
                        val method = request.method.orEmpty()
                        if (method in listOf("POST", "PUT", "DELETE")) {
                            if (
                                request.getHeader("Cookie") != "cairn_session=fixture" ||
                                    request.getHeader("X-CSRF-Token") != "csrf-fixture"
                            )
                                return MockResponse().setResponseCode(403).setBody("{}")
                            calls += Triple(method, path, request.body.readUtf8())
                        }
                        val chat =
                            Chat(
                                id = chatId,
                                title = "Revue du projet",
                                agentName = "Cairn",
                                status = "running",
                                execution =
                                    ConversationExecution(
                                        chatId = chatId,
                                        status = "running",
                                    ),
                                questions = if (answered) emptyList() else listOf(question),
                                messages =
                                    if (edited) emptyList()
                                    else
                                        listOf(
                                            ChatMessage(
                                                id = "00000000-0000-4000-8000-000000000089",
                                                chatId = chatId,
                                                text = "Vérifier les tests",
                                                status = "queued",
                                            )
                                        ),
                                pendingQuestions = if (answered) 0 else 1,
                            )
                        val value =
                            when (path) {
                                "/api/installations/fixture/api/chats/$chatId/share" -> {
                                    if (method == "PUT") shared = true
                                    if (method == "DELETE") shared = false
                                    if (lostShareAnswers.getAndUpdate { maxOf(0, it - 1) } > 0)
                                        return MockResponse()
                                            .setResponseCode(500)
                                            .setBody("{\"error\":\"Réponse perdue\"}")
                                    if (shared)
                                        """{"token":"fixture-link","publicUrl":"https://example.test/conversations/fixture-link","expiresAt":1893456000000}"""
                                    else """{"token":null,"publicUrl":null,"expiresAt":null}"""
                                }
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("csrf-fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(
                                            listOf(
                                                Agent(
                                                    exclusiveNodes = emptyList(),
                                                    plugins = emptyList(),
                                                    revision = "",
                                                    createdAt = 0,
                                                    access =
                                                        AccessPolicy(
                                                            mcpTools =
                                                                build.cairn.contracts.McpTools(
                                                                    emptyMap()
                                                                ),
                                                            projects = null,
                                                            skills = null,
                                                            mcps = null,
                                                        ),
                                                    id = MAIN_AGENT_ID,
                                                    name = "Cairn",
                                                )
                                            )
                                        )
                                    )
                                "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
                                "/api/installations/fixture/api/skills" -> "[]"
                                "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/codex/models" ->
                                    wireJson.encodeToString(
                                        ModelCatalog(
                                            connected = true,
                                            models =
                                                listOf(
                                                    CodingAgentModel(
                                                        model = "gpt-fixture",
                                                        displayName = "Modèle du serveur",
                                                        isDefault = true,
                                                        supportedReasoningEfforts =
                                                            listOf(
                                                                ReasoningOption(
                                                                    reasoningEffort = "low"
                                                                ),
                                                                ReasoningOption(
                                                                    reasoningEffort = "high"
                                                                ),
                                                                ReasoningOption(
                                                                    reasoningEffort = "max"
                                                                ),
                                                            ),
                                                    )
                                                ),
                                        )
                                    )
                                "/api/installations/fixture/api/chats/stream" ->
                                    return stream(LiveState(chats = listOf(chat)))
                                "/api/installations/fixture/api/chats" ->
                                    wireJson.encodeToString(chat)
                                "/api/installations/fixture/api/chats/$chatId/stream" ->
                                    return stream(
                                        LiveState(
                                            chat = chat,
                                            execution = chat.execution,
                                            artifacts =
                                                listOfNotNull(
                                                    artifact.copy(id = "report-v1", version = 1),
                                                    artifact,
                                                    picture,
                                                    failedClip.takeIf { inlineMedia },
                                                ),
                                        ),
                                        listOfNotNull(
                                            firstMessage(),
                                            ChatEvent(
                                                id = 10,
                                                createdAt = 1789315190000,
                                                type = "turn.started",
                                                text = "",
                                            ),
                                            // The call arrives summarized, as its latest
                                            // snapshot: its output loads when it is opened.
                                            summarizedCommand,
                                            event.copy(id = 13),
                                            if (inlineMedia)
                                                event.copy(
                                                    id = 14,
                                                    payload =
                                                        buildJsonObject {
                                                            put(
                                                                "item",
                                                                buildJsonObject {
                                                                    put("id", "plan")
                                                                    put("type", "proposed_plan")
                                                                    put(
                                                                        "text",
                                                                        "![Plan mobile](artifact:image)",
                                                                    )
                                                                },
                                                            )
                                                        },
                                                )
                                            else null,
                                        ),
                                    )
                                "/api/installations/fixture/api/chats/$chatId/event-content" -> {
                                    val full =
                                        wireJson.encodeToString(
                                            summarizedCommand.copy(
                                                payload =
                                                    kotlinx.serialization.json.JsonObject(
                                                        mapOf(
                                                            "item" to
                                                                buildJsonObject {
                                                                    put("id", "command-1")
                                                                    put("type", "command_execution")
                                                                    put(
                                                                        "command",
                                                                        "git status --short",
                                                                    )
                                                                    put("status", "completed")
                                                                    put(
                                                                        "aggregated_output",
                                                                        "Workspace clean",
                                                                    )
                                                                }
                                                        )
                                                    )
                                            )
                                        )
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ChatContentOutput(
                                            chatId = summarizedCommand.chatId,
                                            data = full,
                                            encoding = "utf-8",
                                            eventId = summarizedCommand.id,
                                            format = "json",
                                            nextOffset = null,
                                            offset = 0,
                                            sha256 = "a".repeat(64),
                                            totalBytes =
                                                full.toByteArray(Charsets.UTF_8).size.toLong(),
                                        )
                                    )
                                }
                                "/api/installations/fixture/api/chats/$chatId/messages" ->
                                    wireJson.encodeToString(
                                        ChatMessage(id = "00000000-0000-4000-8000-000000000089")
                                    )
                                "/api/installations/fixture/api/chats/$chatId/questions/question/answer" -> {
                                    answered = true
                                    wireJson.encodeToString(question.copy(status = "answering"))
                                }
                                "/api/installations/fixture/api/chats/$chatId/messages/00000000-0000-4000-8000-000000000089" -> {
                                    edited = true
                                    wireJson.encodeToString(
                                        ChatMessage(id = "00000000-0000-4000-8000-000000000089")
                                    )
                                }
                                "/api/installations/fixture/api/chats/$chatId/artifacts/image" ->
                                    return MockResponse()
                                        .setHeader("Content-Type", "image/png")
                                        .setBody(okio.Buffer().write(pictureBytes))
                                "/api/installations/fixture/api/chats/$chatId/artifacts/report-v2" ->
                                    return MockResponse()
                                        .setHeader("Content-Type", "text/markdown")
                                        .setBody(
                                            "# Compte rendu\n\nLes conversations et les artifacts sont disponibles dans Android.\n\n- Interface native\n- Pièces jointes\n- Notifications périodiques\n"
                                        )
                                else ->
                                    return MockResponse()
                                        .setResponseCode(404)
                                        .setBody("{\"error\":\"Unknown fixture\"}")
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(value)
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                        private val cookies = mutableMapOf<String, String>()

                        override fun read(origin: String) = cookies[origin]

                        override fun write(origin: String, cookie: String?) {
                            if (cookie == null) cookies.remove(origin) else cookies[origin] = cookie
                        }
                    }
                    .apply {
                        write(
                            server.url("/").toString(),
                            "cairn_session=fixture; Path=/; Max-Age=3600",
                        )
                    }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )

            fun waitForComposer() {
                compose.waitUntil(10000) {
                    compose
                        .onAllNodes(hasSetTextAction() and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty() && !vm.state.value.busy
                }
            }

            var compact by mutableStateOf(false)
            lateinit var focus: FocusManager
            compose.setContent {
                focus = LocalFocusManager.current
                val theme by vm.theme.collectAsStateWithLifecycle("system")
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme(theme) {
                    Box(
                        Modifier.fillMaxWidth()
                            .height(if (compact) 520.dp else 915.dp)
                            .testTag("app-viewport")
                    ) {
                        CairnApp(vm = vm)
                    }
                }
            }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithContentDescription("Nouvelle conversation")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodes(hasSetTextAction() and isFocused()).fetchSemanticsNodes().size ==
                    1
            }
            val composer = compose.onNode(hasSetTextAction())
            if (reopenDraftFromRail) {
                composer.performTextInput("Brouillon à conserver")
                compose.runOnIdle { focus.clearFocus() }
                composer.assertIsNotFocused()
                compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodes(hasSetTextAction() and isFocused())
                        .fetchSemanticsNodes()
                        .size == 1
                }
                composer.assertTextContains("Brouillon à conserver")
                vm.api.closeStreams()
                return@use
            }
            composer.performTextInput("Examiner le projet et préparer un compte rendu")
            compose.onNodeWithTag("model-picker").performClick()
            compose.onNode(hasText("Modèle du serveur") and isSelectable()).assertIsSelected()
            // Unknown default effort adds "Par défaut" at stop 0, so "max" is at stop 3.
            compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(3f)
            }
            compose.onNodeWithText("Terminé").performClick()
            compose.onNodeWithContentDescription("Envoyer").performClick()
            waitText("1 question · Répondre")
            if (inlineMedia) {
                val history = compose.onNodeWithTag("conversation-history")
                history.performScrollToNode(hasTestTag("proposed-plan"))
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Plan mobile")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                history.performScrollToNode(hasText("Ouvrir Démo"))
                compose.onNodeWithText("Aperçu indisponible").assertExists()
                history.performScrollToNode(hasText("Autre · Fichier indisponible"))
                compose.onNodeWithText("Invalide · Fichier indisponible").assertExists()
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithContentDescription("Vue mobile")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                // performScrollTo can leave the image under the floating composer.
                // Center the tap in the history's unobscured viewport.
                val image = compose.onNodeWithContentDescription("Vue mobile").performScrollTo()
                val viewport = history.fetchSemanticsNode().boundsInRoot
                val distance = image.fetchSemanticsNode().boundsInRoot.center.y - viewport.center.y
                history.performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, distance) }
                assertTrue(viewport.contains(image.fetchSemanticsNode().boundsInRoot.center))
                image.assertIsDisplayed().performClick()
                waitText("projet.png")
                compose.onNodeWithTag("artifact-page:image").assertIsSelected()
                assertFalse(calls.any { it.second.contains("foreign") })
                compose.onNodeWithContentDescription("Fermer le fichier").performClick()
                vm.api.closeStreams()
                return@use
            }
            if (sharingOnly) {
                shareConversation()
                vm.api.closeStreams()
                return@use
            }
            assertTrue(
                calls.any {
                    it.first == "POST" && it.second == "/api/installations/fixture/api/chats"
                }
            )
            val sent =
                wireJson
                    .parseToJsonElement(calls.first { it.second.endsWith("/messages") }.third)
                    .jsonObject
            assertEquals("", sent["model"]?.jsonPrimitive?.content)
            assertEquals("max", sent["reasoning"]?.jsonPrimitive?.content)
            assertEquals(
                "Examiner le projet et préparer un compte rendu",
                sent["text"]?.jsonPrimitive?.content,
            )
            compose
                .onAllNodesWithText(sent.getValue("text").jsonPrimitive.content)
                .assertCountEquals(1)
            compose.onNodeWithContentDescription("Message remis").assertExists()
            compose.onNodeWithText("Chats").assertDoesNotExist()
            compose.onNodeWithContentDescription("Actualiser l’espace").assertDoesNotExist()
            screenshot("chat")
            compose
                .onNodeWithTag("conversation-history")
                .performScrollToNode(hasTestTag("agent-actions"))
            compose.runOnIdle {
                val activity =
                    androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry.getInstance()
                        .getActivitiesInStage(androidx.test.runner.lifecycle.Stage.RESUMED)
                        .first()
                fun descendants(view: android.view.View): Sequence<android.view.View> = sequence {
                    yield(view)
                    if (view is android.view.ViewGroup)
                        for (index in 0 until view.childCount) yieldAll(
                            descendants(view.getChildAt(index))
                        )
                }
                val view =
                    descendants(activity.window.decorView)
                        .filterIsInstance<android.widget.TextView>()
                        .first { it.text.contains("Ouvrir le compte rendu") }
                val text = view.text as android.text.Spanned
                text
                    .getSpans(0, text.length, android.text.style.ClickableSpan::class.java)
                    .first()
                    .onClick(view)
            }
            waitText("rapport.md")
            compose.onNodeWithContentDescription("Fermer le fichier").performClick()
            compose.onNodeWithText("1 question · Répondre").performClick()
            compose.onNodeWithText("Application entière").performClick()
            compose.onNodeWithText("Envoyer la réponse").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Votre réponse").fetchSemanticsNodes().isEmpty()
            }
            val answer =
                wireJson
                    .parseToJsonElement(calls.first { it.second.endsWith("/answer") }.third)
                    .jsonObject
            assertEquals(
                "application",
                answer["answers"]!!
                    .jsonObject["scope"]!!
                    .jsonObject["selected"]!!
                    .jsonArray
                    .single()
                    .jsonPrimitive
                    .content,
            )
            // Queued follow-ups stay next to the composer, outside the scrolling history.
            compose.onNodeWithTag("conversation-queue").assertIsDisplayed()
            compose.onNodeWithTag("queued-message").performClick()
            compose.onNodeWithText("Modifier", substring = false).performClick()
            compose
                .onNode(hasText("Vérifier les tests") and hasSetTextAction())
                .performTextReplacement("Vérifier aussi les fichiers")
            compose.onNodeWithContentDescription("Modifier").performClick()
            compose.waitUntil(10000) {
                calls.any {
                    it.first == "PUT" &&
                        it.second.endsWith("/messages/00000000-0000-4000-8000-000000000089")
                }
            }
            waitForComposer()
            compose.onNodeWithText("Modifier le message en attente").assertDoesNotExist()
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            waitText("Fichiers 2")
            screenshot("conversation-panel", true)
            compose.openPanelTab("Messages")
            screenshot("conversation-messages", true)
            compose.openPanelTab("Fichiers")
            waitText("Compte rendu")
            compose.onAllNodesWithText("Compte rendu").onLast().assertExists()
            screenshot("artifacts", true)
            compose.onAllNodesWithText("Compte rendu").onLast().performClick()
            waitText("rapport.md")
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasContentDescription("Enregistrer") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            screenshot("artifact-preview", true)
            compose.onNodeWithContentDescription("Suivant").performClick()
            waitText("projet.png")
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithContentDescription("projet.png")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            screenshot("artifact-image", true)
            compose.onNodeWithContentDescription("Fermer le fichier").performClick()
            vm.setTheme("dark")
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithContentDescription("Fermer le panneau")
                    .fetchSemanticsNodes()
                    .isNotEmpty() && kotlinx.coroutines.runBlocking { vm.theme.first() == "dark" }
            }
            compose.waitForIdle()
            compose.onNodeWithContentDescription("Fermer le panneau").performClick()
            screenshot("chat-dark")
            compose
                .onNodeWithTag("conversation-history")
                .performScrollToNode(hasTestTag("agent-actions"))
            // Collapsed, the actions read as one sentence; expanded, as a timeline of steps.
            compose
                .onNodeWithTag("agent-actions")
                .assert(hasText("A lancé 1 commande"))
                .performClick()
            compose.onNodeWithText("État du dépôt Git").assertExists()
            compose.onNodeWithText("État du dépôt Git").performClick()
            compose.onNodeWithTag("agent-step-sheet").assertExists()
            // Its output is read when the step opens.
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Workspace clean").fetchSemanticsNodes().isNotEmpty()
            }
            screenshot("chat-tools-dark")
            compose.onNodeWithContentDescription("Fermer").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithTag("agent-step-sheet").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithTag("agent-actions").performClick()
            compose
                .onNode(hasSetTextAction())
                .performTextInput(
                    "Peux-tu vérifier les changements, regrouper les résultats et préparer une version Android plus lisible ?\nLe chat doit garder de la place pendant la saisie.\nEt préserver les actions utiles.\nMerci !\nUne dernière ligne."
                )
            screenshot("chat-draft-dark")
            compose.runOnIdle { compact = true }
            compose.waitForIdle()
            compose.onNodeWithContentDescription("Envoyer maintenant").assertIsDisplayed()
            compose.onNodeWithContentDescription("Panneau de la conversation").assertIsDisplayed()
            System.getProperty("cairn.screenshots.dir")?.let { dir ->
                compose
                    .onNodeWithTag("app-viewport")
                    .captureToImage()
                    .asAndroidBitmap()
                    .compress(
                        android.graphics.Bitmap.CompressFormat.PNG,
                        100,
                        File(dir, "chat-compact-dark.png").outputStream(),
                    )
            }
            compose.runOnIdle { compact = false }
            compose.onNodeWithContentDescription("Envoyer maintenant").performClick()
            compose.waitUntil(10000) {
                calls.any {
                    it.second.endsWith("/messages") &&
                        wireJson
                            .parseToJsonElement(it.third)
                            .jsonObject["mode"]
                            ?.jsonPrimitive
                            ?.content == "steer"
                }
            }
            waitForComposer()
            compose.onNode(hasSetTextAction()).performTextInput("Brouillon à conserver")
            compose.onNode(hasSetTextAction() and hasText("Brouillon à conserver")).assertExists()
            // New conversations start from the conversation list, not the conversation's options.
            compose
                .onNode(hasContentDescription("Titre de la conversation", substring = true))
                .performClick()
            compose.onNodeWithText("Changer de conversation").performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithContentDescription("Nouvelle conversation")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodes(hasSetTextAction() and isFocused()).fetchSemanticsNodes().size ==
                    1
            }
            assertEquals("Brouillon à conserver", vm.chatDrafts[chatId]?.text)
            compose
                .onNode(hasContentDescription("Titre de la conversation", substring = true))
                .performClick()
            compose.onNodeWithText("Changer de conversation").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Revue du projet").fetchSemanticsNodes().isNotEmpty()
            }
            screenshot("conversation-list", true)
            compose.onAllNodesWithText("Revue du projet").onLast().performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasSetTextAction() and hasText("Brouillon à conserver"))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNode(hasSetTextAction() and hasText("Brouillon à conserver"))
                .assertIsNotFocused()
            vm.setTheme("system")
            vm.api.closeStreams()
        }
    }

    private fun waitText(text: String) {
        compose.waitUntil(10000) {
            compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun screenshot(name: String, dialog: Boolean = false) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        if (!dialog)
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Reconnexion…").fetchSemanticsNodes().isEmpty()
            }
        File(dir).mkdirs()
        (if (dialog) compose.onNode(isDialog()) else compose.onRoot())
            .captureToImage()
            .asAndroidBitmap()
            .let { bitmap ->
                File(dir, "$name.png").outputStream().use {
                    bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
                }
            }
    }
}
