package build.cairn.app.ui

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.core.content.FileProvider
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*

abstract class ImagePasteCases {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test fun pastedImageJoinsTheAttachmentsAndIsSentWithTheMessage() = conversation(false)

    @Test fun resendingAnUnconfirmedImageKeepsTheDraft() = conversation(true)

    private fun conversation(unconfirmed: Boolean) {
        MockWebServer().use { server ->
            val app = ApplicationProvider.getApplicationContext<Application>()
            val uploads = CopyOnWriteArrayList<Pair<String, Long>>()
            val sent = CopyOnWriteArrayList<JsonObject>()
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
            val execution =
                ConversationExecution(
                    chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    status = "succeeded",
                    snapshot =
                        Snapshot(
                            agent = agent,
                            task =
                                build.cairn.contracts.ConversationTaskSnapshot(
                                    agentId = build.cairn.app.data.MAIN_AGENT_ID,
                                    id = "00000000-0000-4000-8000-000000000003",
                                    name = "Fixture",
                                    prompt = "Fixture",
                                ),
                        ),
                )
            val resolutions = CopyOnWriteArrayList<JsonObject>()
            val messageId = "55555555-5555-4555-8555-555555555555"
            val imageOnly =
                ChatMessage(
                    chatId = execution.chatId,
                    id = messageId,
                    status = "cancelled",
                    attachments =
                        listOf(
                            ChatAttachment(
                                id = "77777777-7777-4777-8777-777777777777",
                                chatId = execution.chatId,
                                name = "image.png",
                                size = 40,
                                mediaType = "image/png",
                                kind = "image",
                            )
                        ),
                )
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Capture",
                    messages = if (unconfirmed) listOf(imageOnly) else emptyList(),
                    agentName = agent.name,
                    execution = execution,
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        ) {
                            val frame =
                                "event: batch\nid: 1\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), LiveState(chat = chat, execution = execution), true, false))}\n\n"
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody(frame + ": keepalive\n\n".repeat(10000))
                                .throttleBody(
                                    frame.toByteArray().size.toLong(),
                                    1,
                                    java.util.concurrent.TimeUnit.SECONDS,
                                )
                        }
                        if (
                            request.method == "PUT" &&
                                path.startsWith(
                                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/attachments/"
                                )
                        ) {
                            val id = path.substringAfterLast('/')
                            val name = request.requestUrl!!.queryParameter("name")!!
                            uploads += name to request.bodySize
                            return MockResponse()
                                .setBody(
                                    wireJson.encodeToString(
                                        ChatAttachment(
                                            id = id,
                                            chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                                            name = name,
                                            size = request.bodySize.toInt(),
                                            mediaType = "image/png",
                                            kind = "image",
                                        )
                                    )
                                )
                        }
                        if (path.endsWith("/messages/$messageId/resolve")) {
                            resolutions +=
                                wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                            return MockResponse().setBody("""{"resentMessageId":"new"}""")
                        }
                        val body =
                            when (path) {
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(listOf(agent))
                                    )
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/messages" -> {
                                    sent +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    wireJson.encodeToString(
                                        ChatMessage(
                                            id = sent.last().getValue("id").jsonPrimitive.content
                                        )
                                    )
                                }
                                "/api/installations/fixture/api/codex/models" ->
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
            val vm = CairnViewModel(app, PasteVault(), beaconOrigin = "")
            // Match MainActivity and the workspace Scaffold. Otherwise the test activity can
            // pan the notice off screen when the keyboard opens over the draft.
            compose.runOnUiThread {
                @Suppress("DEPRECATION")
                compose.activity.window.setSoftInputMode(
                    WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                )
            }
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    if (!vm.state.value.session.authenticated)
                        vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated)
                        Box(Modifier.fillMaxSize().systemBarsPadding().imePadding()) {
                            ChatScreen(
                                vm,
                                state,
                                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                                openChat = {},
                            )
                        }
                }
            }
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Votre message…").fetchSemanticsNodes().isNotEmpty() &&
                    !vm.state.value.busy
            }
            if (unconfirmed) {
                val field = compose.onNode(hasSetTextAction())
                field.performTextInput("Brouillon")

                // The composer can be ready before the stream delivers the cancelled message.
                val notice =
                    compose.onNode(
                        hasText("Livraison non confirmée (1)") and hasClickAction() and isEnabled()
                    )
                compose.waitUntil(10000) { notice.isDisplayed() }
                notice.performTouchInput { click() }
                compose.onNodeWithText("Renvoyer").performScrollTo().performClick()
                // Read semantics to advance Robolectric's UI loop while the
                // request completes, just as the normal-send case does below.
                compose.waitUntil(10000) {
                    compose.onAllNodesWithText("Renvoyer").fetchSemanticsNodes().isNotEmpty() &&
                        resolutions.isNotEmpty() &&
                        !vm.state.value.busy
                }
                assertEquals(JsonPrimitive(true), resolutions.single()["resend"])
                assertTrue(sent.isEmpty())
                field.assertTextContains("Brouillon")
                return
            }
            // Account restoration purges files from the previous installation context.
            val image =
                File(app.cacheDir, "cairn-files/capture.png").apply {
                    parentFile!!.mkdirs()
                    writeBytes(ByteArray(2048) { it.toByte() })
                }
            val uri = FileProvider.getUriForFile(app, "${app.packageName}.files", image)
            val field = compose.onNode(hasSetTextAction())
            field.performTextInput("Regarde cette capture")
            compose.runOnIdle {
                app.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newUri(app.contentResolver, "Capture", uri))
            }
            field.performSemanticsAction(SemanticsActions.PasteText)
            // The image shows as a thumbnail in the composer tray, labelled with its name.
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription("capture.png")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            // The image becomes an attachment; the text stays as typed.
            assertEquals(
                "Regarde cette capture",
                field
                    .fetchSemanticsNode()
                    .config[androidx.compose.ui.semantics.SemanticsProperties.EditableText]
                    .text,
            )
            compose.onNodeWithContentDescription("Retirer capture.png").assertExists()
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithTag("conversation-send").performClick()
            // The composer empties once the message is accepted; querying it keeps the UI loop
            // running.
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Votre message…").fetchSemanticsNodes().isNotEmpty()
            }
            assertEquals(1, sent.size)
            assertEquals(listOf("capture.png" to 2048L), uploads.toList())
            assertEquals("Regarde cette capture", sent[0]["text"]?.jsonPrimitive?.content)
            assertEquals(1, sent[0]["attachmentIds"]?.jsonArray?.size)
            // Plain text still pastes into the message.
            compose.runOnIdle {
                app.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("Texte", "Texte collé"))
            }
            field.performSemanticsAction(SemanticsActions.PasteText)
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasText("Texte collé") and hasSetTextAction())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Retirer capture.png").assertDoesNotExist()
        }
    }
}

private class PasteVault : SessionVault {
    private val values = mutableMapOf<String, String>()

    override fun read(origin: String) = values[origin]

    override fun write(origin: String, cookie: String?) {
        if (cookie == null) values.remove(origin) else values[origin] = cookie
    }
}
