@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.Manifest
import android.app.Application
import android.os.SystemClock
import android.provider.Settings
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.LocalActivity
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.SoftwareKeyboardController
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import build.cairn.app.data.*
import java.io.File
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Actual Android rendering with a local test-only API; never touches a user's server. */
internal class ParityDeviceCases(private val compose: ComposeContentTestRule) {
    private val timestamp = System.currentTimeMillis()
    private val outcome =
        TaskOutcome(
            "blocked",
            "Les modifications ont été vérifiées ; la publication attend votre accord.",
            listOf(
                "Tests de navigation et de conversation réussis.",
                "Compte rendu disponible dans les fichiers.",
            ),
            timestamp,
            "message",
        )
    private val chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1"
    private val execution =
        ConversationExecution(
            chatId = chatId,
            status = "succeeded",
            summary =
                "## Revue terminée\n\nLes changements sont prêts. La navigation est plus claire et la conversation reste au centre de l’écran.",
            snapshot =
                Snapshot(
                    agent =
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
                        ),
                    task = build.cairn.contracts.ConversationTaskSnapshot(id = chatId),
                ),
            outcome = outcome,
        )
    private val chat =
        Chat(
            id = chatId,
            title = "Simplifier l’interface mobile",
            agentName = "Agent principal",
            projectName = "Cairn",
            execution = execution,
            updatedAt = timestamp,
        )
    private val events =
        listOf(
            ChatEvent(
                id = 1,
                createdAt = timestamp - 60000,
                type = "chat.user",
                text = "Peux-tu simplifier cette interface et vérifier les détails ?",
            ),
            ChatEvent(
                id = 2,
                createdAt = timestamp,
                type = "item.completed",
                text = "",
                payload =
                    kotlinx.serialization.json.JsonObject(
                        mapOf(
                            "item" to
                                buildJsonObject {
                                    put("id", "reply")
                                    put("type", "agent_message")
                                    put(
                                        "text",
                                        "La nouvelle interface est prête.\n\n- Navigation compacte\n- Détails accessibles à la demande\n- Plus de place pour la conversation\n\nLes mots longs restent dans le message : https://example.test/" +
                                            "longue-adresse".repeat(8),
                                    )
                                }
                        )
                    ),
            ),
        )

    private val chats =
        listOf(
            chat,
            chat.copy(
                id = "other",
                title = "Préparer la prochaine version",
                pendingQuestions = 1,
            ),
            chat.copy(
                id = "old",
                title = "Explorer les résultats",
                updatedAt = timestamp - 172800000,
            ),
        )

    private fun stream(state: LiveState): MockResponse {
        val frame =
            "event: batch\nid: 2\ndata: ${wireJson.encodeToString(LiveBatch(events, state, true, false))}\n\n"
        return MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(frame + ": keepalive\n\n".repeat(100000))
            .throttleBody(
                frame.toByteArray().size.toLong(),
                1,
                java.util.concurrent.TimeUnit.SECONDS,
            )
    }

    private fun fixture(server: MockWebServer, filChats: List<Chat> = chats): CairnViewModel {
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val path = request.path!!.substringBefore('?')
                    if (
                        path.startsWith("/api/installations/fixture/api/chats/") &&
                            path.endsWith("/stream") &&
                            path != "/api/installations/fixture/api/chats/stream"
                    ) {
                        val chatId = path.substringBeforeLast('/').substringAfterLast('/')

                        return stream(
                            LiveState(
                                chat = chats.single { it.id == chatId },
                                execution = chat.execution,
                            )
                        )
                    }
                    if (path == "/api/installations/fixture/api/chats/stream")
                        return stream(LiveState(chats = filChats))
                    val body =
                        when (path) {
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
                                                id = MAIN_AGENT_ID,
                                                name = "Agent principal",
                                            )
                                        )
                                    )
                                )
                            "/api/installations/fixture/api/schedule/preview" ->
                                "{\"occurrences\":[${timestamp + 86400000},${timestamp + 8 * 86400000}]}"
                            "/api/installations/fixture/api/projects" ->
                                wireJson.encodeToString(
                                    build.cairn.contracts.ListProjectsOutput(
                                        listOf(
                                            Project("46d045dd-9bce-51e3-8a99-65aa9384efc9", "Cairn")
                                        )
                                    )
                                )
                            "/api/installations/fixture/api/skills" -> "[]"
                            "/api/installations/fixture/api/accounts" ->
                                """{"accounts":[{"id":"fixture-codex","name":"Codex","state":"ready","provider":"codex","remainingPercent":64}]}"""
                            "/api/installations/fixture/api/plugins" ->
                                """{"capabilities":[],"connections":[],"packages":[]}"""
                            "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                            else -> "{}"
                        }
                    return MockResponse()
                        .setHeader("Content-Type", "application/json")
                        .setBody(body)
                }
            }
        val application = ApplicationProvider.getApplicationContext<Application>()

        return CairnViewModel(application, beaconOrigin = "").also { vm ->
            runBlocking {
                vm.state.first { it.ready }
                vm.connect(server.url("/").toString())
            }
        }
    }

    private fun capture(name: String) {
        compose.waitForIdle()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val dir =
            File(instrumentation.targetContext.filesDir, "parity-screenshots").apply { mkdirs() }
        checkNotNull(instrumentation.uiAutomation.takeScreenshot()).let { image ->
            File(dir, "$name.png").outputStream().use {
                image.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
            }
            image.recycle()
        }
    }

    fun filSectionsAndSettings() {
        val preferences =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .getSharedPreferences("fil_sections", android.content.Context.MODE_PRIVATE)
        val previous = preferences.all
        preferences.edit().clear().apply()
        try {
            MockWebServer().use { server ->
                val filChats =
                    listOf(
                        chat.copy(
                            id = "d96d8e3a-c0c5-43a0-8ef7-d2166bfaded7",
                            title = "Choisir la pagination",
                            pendingQuestions = 1,
                        ),
                        chat.copy(
                            id = "41daed28-8066-4df3-9fe6-6a69eaccc3fc",
                            title = "Préparer les notes de version",
                            status = "succeeded",
                            unread = true,
                            finishedAt = timestamp,
                        ),
                        chat.copy(
                            id = "e8802e86-3eda-4135-9b79-6dfe04692bb2",
                            title = "Mettre à jour la documentation",
                            status = "running",
                        ),
                        chat.copy(
                            id = "472c80fa-edf9-4b2b-a854-89ada3b669eb",
                            title = "Relire le guide d’installation",
                            snoozedUntil = timestamp + 3_600_000,
                        ),
                        chat,
                    )
                val vm = fixture(server, filChats)
                try {
                    compose.setContent {
                        // The composer meets the keyboard only in the app's own window setup.
                        val activity = LocalActivity.current as ComponentActivity
                        SideEffect {
                            activity.enableEdgeToEdge()
                            @Suppress("DEPRECATION")
                            activity.window.setSoftInputMode(
                                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                            )
                        }
                        CairnTheme("light") { CairnApp(vm = vm) }
                    }
                    compose.waitUntil(30000) {
                        compose
                            .onAllNodesWithTag("fil-section-needs_you")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    val list = compose.onNodeWithTag("fil")
                    val recent = compose.onNodeWithTag("fil-section-recent")
                    val collapsed =
                        SemanticsMatcher.expectValue(
                            SemanticsProperties.StateDescription,
                            "Repliée",
                        )
                    compose.onNodeWithTag("fil-section-needs_you").assertTextContains("À traiter")
                    list.performScrollToNode(hasTestTag("fil-section-unread"))
                    compose.onNodeWithTag("fil-section-unread").assertTextContains("À lire")
                    compose.onNodeWithText("Tout marquer lu").assertExists()
                    list.performScrollToNode(hasTestTag("fil-section-live"))
                    compose.onNodeWithTag("fil-section-live").assertTextContains("En cours")
                    list.performScrollToNode(hasTestTag("fil-section-recent"))
                    recent.assert(collapsed).assertTextContains("1")
                    compose.onNodeWithText(chat.title).assertDoesNotExist()
                    list.performScrollToIndex(0)
                    capture("fil-sections")

                    // The page stays visible, blurred, under the conversation it unfolds into.
                    compose.onNodeWithContentDescription("Nouvelle conversation").performClick()
                    compose.waitUntil(15000) {
                        compose
                            .onAllNodesWithTag("page-backdrop")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    compose.waitUntil(15000) {
                        compose.onAllNodesWithTag("fil").fetchSemanticsNodes().isEmpty()
                    }
                    compose
                        .onNode(
                            hasContentDescription("Agent : ", substring = true) and
                                hasAnyAncestor(hasTestTag("composer-target"))
                        )
                        .performClick()
                    compose.onNodeWithTag("new-conversation-target").assertExists()
                    capture("new-conversation-target")
                    compose
                        .onNode(
                            hasContentDescription("Agent : ", substring = true) and
                                hasAnyAncestor(hasTestTag("composer-target"))
                        )
                        .performClick()
                    compose.onNodeWithTag("new-conversation-target").assertDoesNotExist()
                    capture("new-conversation-backdrop")
                    compose.onNodeWithContentDescription("Fermer").performClick()
                    compose.waitUntil(15000) {
                        compose.onAllNodesWithTag("page-backdrop").fetchSemanticsNodes().isEmpty()
                    }

                    val waiting = compose.onNodeWithTag("fil-section-waiting")
                    list.performScrollToNode(hasTestTag("fil-section-waiting"))
                    waiting.performClick().assert(collapsed)
                    compose.onNodeWithContentDescription("Espace").performClick()
                    compose.onNodeWithTag("space").assertIsDisplayed()
                    compose.waitUntil(15000) {
                        compose
                            .onAllNodesWithText("64 %", substring = true)
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    capture("space")
                    compose.openSettingsFromSpace()
                    compose.onNodeWithText("Installation").performScrollTo().assertExists()
                    compose.onNodeWithText("Cet appareil").performScrollTo().assertExists()
                    capture("settings-grouped")
                    compose.onNodeWithContentDescription("Retour").performClick()
                    compose.onNodeWithContentDescription("Fil").performClick()
                    list.performScrollToNode(hasTestTag("fil-section-waiting"))
                    waiting.assert(collapsed)
                    compose.onNodeWithText("Relire le guide d’installation").assertDoesNotExist()
                } finally {
                    vm.api.closeStreams()
                }
            }
        } finally {
            preferences
                .edit()
                .clear()
                .apply {
                    previous.forEach { (key, value) -> putBoolean(key, value as Boolean) }
                }
                .apply()
        }
    }

    private fun withSoftwareKeyboard(block: () -> Unit) {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        val resolver = InstrumentationRegistry.getInstrumentation().targetContext.contentResolver
        val setting = "show_ime_with_hard_keyboard"
        val original = Settings.Secure.getString(resolver, setting)
        fun restoreSetting(value: String?) {
            automation.adoptShellPermissionIdentity(Manifest.permission.WRITE_SECURE_SETTINGS)
            try {
                check(Settings.Secure.putString(resolver, setting, value))
            } finally {
                automation.dropShellPermissionIdentity()
            }
        }
        // CI emulators expose a hardware keyboard. Exercise a real IME, and restore
        // the device preference afterward so standalone device runs leave no change.
        try {
            restoreSetting("1")
            block()
        } finally {
            restoreSetting(original)
        }
    }

    fun compactChatEvidenceAndSwitcher() = withSoftwareKeyboard {
        MockWebServer().use { server ->
            val vm = fixture(server)
            try {
                var dark by mutableStateOf(true)
                var fontScale by mutableFloatStateOf(1f)
                var imeVisible = false
                var keyboard: SoftwareKeyboardController? = null
                compose.setContent {
                    val visible = WindowInsets.isImeVisible
                    val controller = LocalSoftwareKeyboardController.current
                    SideEffect {
                        imeVisible = visible
                        keyboard = controller
                    }
                    val density = LocalDensity.current
                    CompositionLocalProvider(
                        LocalDensity provides Density(density.density, fontScale)
                    ) {
                        CairnTheme(if (dark) "dark" else "light") { CairnApp(vm = vm) }
                    }
                }
                compose.openRecentFilSection()
                compose.waitUntil(30000) {
                    compose.onAllNodesWithText(chat.title).fetchSemanticsNodes().isNotEmpty()
                }
                capture("conversation-list-dark")
                compose.onNodeWithText(chat.title).performClick()
                compose.waitUntil(30000) {
                    compose.onAllNodesWithText("Tâche bloquée").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("Tâche bloquée").performScrollTo()
                compose.onNodeWithText("Détails").performClick()
                capture("chat-evidence-dark")
                compose
                    .onNode(hasContentDescription("Titre de la conversation", substring = true))
                    .performClick()
                compose.onNodeWithText("Changer de conversation").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithText("Préparer la prochaine version")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                capture("conversation-switcher-dark")
                compose.onNodeWithContentDescription("Rechercher une conversation").performClick()
                val drawer = hasAnyAncestor(hasTestTag("conversation-list-drawer"))
                compose.onNode(hasSetTextAction() and drawer).performTextInput("prochaine")
                // Removed LazyColumn rows can retain semantics during their exit animation.
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText("Explorer les résultats")
                        .fetchSemanticsNodes()
                        .isEmpty()
                }
                compose.onNodeWithText("Explorer les résultats").assertDoesNotExist()
                compose.onNodeWithText("Préparer la prochaine version").performClick()
                compose.waitUntil(30000) {
                    compose
                        .onAllNodesWithTag("conversation-list-drawer")
                        .fetchSemanticsNodes()
                        .isEmpty() &&
                        compose
                            .onAllNodesWithText("Préparer la prochaine version")
                            .fetchSemanticsNodes()
                            .isNotEmpty() &&
                        compose
                            .onAllNodesWithText("Tâche bloquée")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                }
                compose.runOnIdle {
                    dark = false
                    fontScale = 1.3f
                }
                capture("chat-large-text-light")
                compose
                    .onNode(hasSetTextAction())
                    .performClick()
                    .performTextInput("Un brouillon sur téléphone")
                compose.onNode(hasSetTextAction()).assertIsFocused()
                // Showing the IME is best-effort while Android establishes the input
                // connection. Android ignores a request while it still counts the previous one,
                // even a lost one: withdraw it before asking again, until real insets confirm
                // visibility.
                var asked: Long? = null
                compose.waitUntil(30000) {
                    compose.runOnIdle {
                        val controller = checkNotNull(keyboard)
                        val since = asked
                        if (!imeVisible && since == null) {
                            controller.show()
                            asked = SystemClock.uptimeMillis()
                        } else if (!imeVisible && SystemClock.uptimeMillis() - since!! > 3000) {
                            controller.hide()
                            asked = null
                        }
                    }
                    imeVisible
                }
                compose.onNodeWithContentDescription("Envoyer").assertIsDisplayed()
                capture("chat-keyboard-light")
                InstrumentationRegistry.getInstrumentation()
                    .sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
                compose.waitUntil(15000) {
                    compose.onAllNodes(hasSetTextAction()).fetchSemanticsNodes()
                    !imeVisible
                }
                compose
                    .onNode(hasSetTextAction() and hasText("Un brouillon sur téléphone"))
                    .assertIsDisplayed()
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithText("Plein écran").assertDoesNotExist()
                compose.openPanelTab("Messages")
                compose.onNodeWithText("Aller au dernier message").assertIsDisplayed()
                capture("chat-prompts-light")
                compose.onNodeWithContentDescription("Fermer le panneau").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasSetTextAction() and hasText("Un brouillon sur téléphone"))
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose
                    .onNode(hasSetTextAction() and hasText("Un brouillon sur téléphone"))
                    .assertExists()
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose
                    .onNodeWithText("Détails de la conversation")
                    .performScrollTo()
                    .performClick()
                compose.onAllNodesWithText("Agent principal").onLast().assertExists()
                capture("chat-details-light")
            } finally {
                vm.api.closeStreams()
            }
        }
    }
}

@RunWith(AndroidJUnit4::class)
class ParityDeviceTest {
    @get:Rule val compose = createComposeRule()

    @Test fun filSectionsAndSettings() = ParityDeviceCases(compose).filSectionsAndSettings()

    @Test
    fun compactChatEvidenceAndSwitcher() =
        ParityDeviceCases(compose).compactChatEvidenceAndSwitcher()
}
