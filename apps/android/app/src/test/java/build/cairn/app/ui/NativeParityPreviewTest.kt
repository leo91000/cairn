package build.cairn.app.ui

import android.app.Application
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.compose.LocalActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.File
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Native Android rendering previews; these are explicitly not emulator captures. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class NativeParityPreviewTest {
    @get:Rule val compose = createComposeRule()

    @org.junit.Before
    fun prepare() {
        val app = ApplicationProvider.getApplicationContext<Application>()

        androidx.work.testing.WorkManagerTestInitHelper.initializeTestWorkManager(
            app,
            androidx.work.Configuration.Builder()
                .setExecutor(androidx.work.testing.SynchronousExecutor())
                .build(),
        )
    }

    @org.junit.After
    fun finish() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    @Test fun phoneConversationEvidenceAndTaskLayout() = preview(false)

    @Test
    @Config(qualifiers = "w1280dp-h800dp-mdpi")
    fun tabletTaskInboxAndConversationLayout() = preview(true)

    @Test
    @Config(qualifiers = "w360dp-h800dp-mdpi")
    fun filFilesAndComposerStayCompactOnSmallPhone() = preview(false, compact = true)

    @Test
    @Config(qualifiers = "w360dp-h800dp-mdpi")
    fun filRemainsReadableWithEnlargedText() = preview(false, compact = true, largeText = true)

    private fun preview(wide: Boolean, compact: Boolean = false, largeText: Boolean = false) {
        MockWebServer().use { server ->
            val now = System.currentTimeMillis()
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
            val project = Project("46d045dd-9bce-51e3-8a99-65aa9384efc9", "Cairn")
            val outcome =
                TaskOutcome(
                    "blocked",
                    "Les changements sont prêts ; la publication attend votre accord.",
                    listOf(
                        "Vérifications réussies et compte rendu préparé.",
                        "La navigation et les messages longs ont été vérifiés.",
                    ),
                    now,
                    "reply",
                )
            val chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1"
            val execution =
                ConversationExecution(
                    chatId = chatId,
                    status = "succeeded",
                    snapshot =
                        Snapshot(
                            agent = agent,
                            project = project,
                            task = build.cairn.contracts.ConversationTaskSnapshot(id = chatId),
                        ),
                    outcome = outcome,
                )
            val chat =
                Chat(
                    id = chatId,
                    title = "Simplifier l’interface mobile",
                    agentName = agent.name,
                    projectName = project.name,
                    execution = execution,
                    updatedAt = now,
                )
            val files =
                if (compact)
                    listOf(
                        Deliverable(
                            id = "report",
                            chatId = chatId,
                            key = "report",
                            messageId = "reply",
                            title = "Compte rendu de la version",
                            name = "rapport.md",
                            kind = "markdown",
                            mediaType = "text/markdown",
                            size = 12288,
                            createdAt = now,
                            group = "Rapports",
                        ),
                        Deliverable(
                            id = "notes",
                            chatId = chatId,
                            key = "notes",
                            messageId = "reply",
                            title = "Notes de validation",
                            name = "validation.md",
                            kind = "markdown",
                            mediaType = "text/markdown",
                            size = 8192,
                            createdAt = now,
                            group = "Rapports",
                        ),
                        Deliverable(
                            id = "changes",
                            chatId = chatId,
                            key = "changes",
                            messageId = "reply",
                            title = "Détails des modifications",
                            name = "modifications.md",
                            kind = "markdown",
                            mediaType = "text/markdown",
                            size = 4096,
                            createdAt = now,
                            group = "Rapports",
                        ),
                    )
                else emptyList()
            val reply =
                if (compact)
                    "La nouvelle interface est prête. **La lecture est plus légère** : les messages gardent leur place et les fichiers prennent moins de hauteur.\n\n" +
                        "Les détails restent accessibles au toucher, sans encombrer la conversation."
                else
                    "La nouvelle interface est prête.\n\n- Navigation compacte et explicite\n- Détails disponibles à la demande\n- Plus de place pour la conversation\n\nLes longues adresses restent lisibles : https://example.test/" +
                        "une-longue-adresse-".repeat(7)
            val events =
                listOf(
                    ChatEvent(
                        id = 1,
                        createdAt = now - 60000,
                        type = "chat.user",
                        text = "Peux-tu simplifier cette interface ?",
                    ),
                    ChatEvent(
                        id = 2,
                        createdAt = now,
                        type = "item.completed",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "item" to
                                        buildJsonObject {
                                            put("id", "reply")
                                            put("type", "agent_message")
                                            put("text", reply)
                                        }
                                )
                            ),
                    ),
                )
            fun stream(state: LiveState): MockResponse {
                val frame =
                    "event: batch\nid: 2\ndata: ${wireJson.encodeToString(timelineBatch(events, state.copy(artifacts = files), true, false))}\n\n"
                return MockResponse()
                    .setHeader("Content-Type", "text/event-stream")
                    .setBody(frame + ": keepalive\n\n".repeat(100000))
                    .throttleBody(
                        frame.toByteArray().size.toLong(),
                        1,
                        java.util.concurrent.TimeUnit.SECONDS,
                    )
            }
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        if (
                            request.path!!.startsWith(
                                "/api/installations/fixture/api/chats/$chatId/artifacts/"
                            )
                        )
                            return MockResponse()
                                .setHeader("Content-Type", "text/markdown")
                                .setBody("# Compte rendu\n\nLa revue est terminée.")
                        val body =
                            when (request.path!!.substringBefore('?')) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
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
                                                    id = "b918f201-4801-5816-afec-b8facde634f4",
                                                    name = "Agent spécialisé",
                                                ),
                                                agent,
                                            )
                                        )
                                    )
                                "/api/installations/fixture/api/projects" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListProjectsOutput(listOf(project))
                                    )
                                "/api/installations/fixture/api/schedule/preview" ->
                                    """{"occurrences":[${now + 86400000},${now + 8 * 86400000}]}"""
                                "/api/installations/fixture/api/chats/stream" ->
                                    return stream(LiveState(chats = listOf(chat)))
                                "/api/installations/fixture/api/chats/$chatId/stream" ->
                                    return stream(
                                        LiveState(chat = chat, execution = chat.execution)
                                    )
                                "/api/installations/fixture/api/skills" -> "[]"
                                "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                else -> "{}"
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            lateinit var activity: ComponentActivity
            compose.setContent {
                activity = LocalActivity.current as ComponentActivity
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                val density = LocalDensity.current
                CompositionLocalProvider(
                    LocalDensity provides
                        Density(density.density, if (largeText) 1.3f else density.fontScale)
                ) {
                    CairnTheme("dark") { CairnApp(vm = vm) }
                }
            }
            try {
                compose.openRecentFilSection()
                waitText(chat.title)
                if (!wide) {
                    compose.onNodeWithText(chat.title).performClick()
                    waitText("Tâche bloquée")
                    compose
                        .onNodeWithTag("conversation-history")
                        .performScrollToNode(hasText("Tâche bloquée"))
                    awaitMarkdown(activity, "La nouvelle interface")
                    if (compact) {
                        val composer = compose.onNodeWithTag("conversation-composer")
                        composer
                            .assertIsDisplayed()
                            .assertCompactHeight(if (largeText) 72.dp else 60.dp)
                        capture(if (largeText) "folded-large" else "folded")
                        compose.onNodeWithTag("composer-disclosure").performClick()
                        compose
                            .onNode(hasSetTextAction())
                            .assertIsFocused()
                            .performTextInput("Tester sur mobile")
                        // Message field plus one toolbar holding attach, agent/model/effort and
                        // send.
                        composer
                            .assertIsDisplayed()
                            .assertCompactHeight(if (largeText) 136.dp else 112.dp)
                        compose
                            .onNodeWithTag("model-picker")
                            .assertIsDisplayed()
                            .assert(hasContentDescription("Codex", substring = true))
                        compose
                            .onNodeWithTag("conversation-header")
                            .assertCompactHeight(if (largeText) 80.dp else 64.dp)
                        compose
                            .onNodeWithTag("conversation-files")
                            .assertIsDisplayed()
                            .assertCompactHeight(if (largeText) 116.dp else 88.dp)
                        val sendBounds =
                            compose.onNodeWithTag("conversation-send").getUnclippedBoundsInRoot()
                        org.junit.Assert.assertEquals(48.dp, sendBounds.bottom - sendBounds.top)
                        org.junit.Assert.assertEquals(48.dp, sendBounds.right - sendBounds.left)
                        val faceBounds =
                            compose
                                .onNodeWithTag("conversation-send-face", useUnmergedTree = true)
                                .getUnclippedBoundsInRoot()
                        org.junit.Assert.assertEquals(40.dp, faceBounds.bottom - faceBounds.top)
                        org.junit.Assert.assertEquals(40.dp, faceBounds.right - faceBounds.left)
                        val name = if (largeText) "fil-phone-large-text" else "fil-phone-density"
                        capture(name)
                        compose.onNodeWithTag("conversation-history").performTouchInput {
                            click(centerLeft)
                        }
                        compose
                            .onNodeWithContentDescription("Développer la saisie")
                            .assertIsDisplayed()
                            .performClick()
                        compose.onNode(hasSetTextAction()).assertTextContains("Tester sur mobile")
                        compose.onNode(hasSetTextAction()).performTextReplacement("$")
                        compose.onNodeWithTag("skill-suggestions").assertIsDisplayed()
                        compose.onNodeWithTag("conversation-history").performTouchInput {
                            click(centerLeft)
                        }
                        compose.onNodeWithTag("skill-suggestions").assertDoesNotExist()
                        compose.onNodeWithContentDescription("Développer la saisie").performClick()
                        compose.onNodeWithTag("skill-suggestions").assertIsDisplayed()
                        compose
                            .onNode(hasSetTextAction())
                            .performTextReplacement("Tester sur mobile")
                        // Compact presentation must retain access to every file and the native
                        // viewer.
                        compose.onNodeWithTag("conversation-files").performScrollToIndex(2)
                        compose
                            .onNodeWithText("Détails des modifications")
                            .assertIsDisplayed()
                            .performClick()
                        waitText("modifications.md")
                        compose.onNodeWithText("Version 1").assertExists()
                        return
                    }
                    capture("chat-phone-dark")
                    compose.onNodeWithText("Détails").performClick()
                    compose.onNode(hasText("Rapporté par", substring = true)).performScrollTo()
                    capture("chat-evidence-phone-dark")
                    compose.runOnIdle { activity.onBackPressedDispatcher.onBackPressed() }
                    waitDescription("Règles")
                }
            } finally {
                vm.api.closeStreams()
            }
        }
    }

    private fun SemanticsNodeInteraction.assertCompactHeight(maximum: androidx.compose.ui.unit.Dp) {
        val bounds = getUnclippedBoundsInRoot()
        val measured = bounds.bottom - bounds.top
        org.junit.Assert.assertTrue(
            "Expected height <= $maximum, measured $measured",
            measured <= maximum,
        )
    }

    private fun waitDescription(value: String, substring: Boolean = false) {
        compose.waitUntil(15000) {
            compose
                .onAllNodesWithContentDescription(value, substring = substring)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    private fun waitText(value: String) {
        compose.waitUntil(15000) {
            compose.onAllNodesWithText(value).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun awaitMarkdown(activity: ComponentActivity, text: String) {
        fun textViews(view: View): List<TextView> =
            when (view) {
                is TextView -> listOf(view)
                is ViewGroup -> (0 until view.childCount).flatMap { textViews(view.getChildAt(it)) }
                else -> emptyList()
            }
        compose.waitUntil(15000) {
            compose.onRoot().fetchSemanticsNode()
            textViews(activity.window.decorView).any { it.text.contains(text) }
        }
    }

    private fun capture(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        compose.waitForIdle()
        File(dir).mkdirs()
        val target =
            if (compose.onAllNodes(isDialog()).fetchSemanticsNodes().isNotEmpty())
                compose.onNode(isDialog())
            else compose.onRoot()
        target
            .captureToImage()
            .asAndroidBitmap()
            .compress(
                android.graphics.Bitmap.CompressFormat.PNG,
                100,
                File(dir, "$name.png").outputStream(),
            )
    }
}
