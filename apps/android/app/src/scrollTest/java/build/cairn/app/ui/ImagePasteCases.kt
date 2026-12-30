package build.cairn.app.ui

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicTextField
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
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*

abstract class ImagePasteCases {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun pastingAnAssignmentBeforeAnEarlierTokenKeepsTwoIndependentMarkers() {
        val composer = ComposerState(ChatDraft(text = "left next"))
        compose.setContent {
            CairnTheme {
                BasicTextField(state = composer.field, inputTransformation = composer.review)
            }
        }
        val field = compose.onNode(hasSetTextAction())
        field.performClick()
        val app = ApplicationProvider.getApplicationContext<Application>()
        val first = "ghp_0123456789abcdefghij"
        for (value in listOf(first, "API_KEY=synthetic-fixture")) {
            compose.runOnIdle {
                composer.field.edit { selection = androidx.compose.ui.text.TextRange(4) }
                app.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("fixture", value))
            }
            field.performSemanticsAction(SemanticsActions.PasteText)
        }
        field.assertTextContains("left⟦masqué 2⟧⟦masqué 1⟧ next")
        compose.runOnIdle {
            composer.review.include("⟦masqué 1⟧", composer.text)
            assertEquals(
                "left⟦masqué 2⟧$first next",
                composer.review.forDelivery(composer.text, composer.text),
            )
        }
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun consecutivePastesStayBeforeTheSuffixEvenWhenTheFirstConsumesAClosingQuote() {
        var draft by mutableStateOf("password=\"\" then follow-up")
        compose.setContent {
            CairnTheme { ProtectedField("Message", draft, { draft = it }) }
        }
        val field = compose.onNode(hasSetTextAction())
        field.performClick()
        field.performTextInputSelection(androidx.compose.ui.text.TextRange("password=\"".length))
        val app = ApplicationProvider.getApplicationContext<Application>()
        for (value in listOf("ghp_0123456789abcdefghij", "sk-0123456789abcdefghij")) {
            compose.runOnIdle {
                app.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("fixture", value))
            }
            field.performSemanticsAction(SemanticsActions.PasteText)
        }
        compose.runOnIdle {
            assertEquals("[secret retiré][secret retiré] then follow-up", draft)
        }
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun secondaryPasteUsesTheSelectionEvenWhenANeighborRepeatsTheFirstLetter() {
        var draft by mutableStateOf("lefts")
        compose.setContent {
            CairnTheme { ProtectedField("Message", draft, { draft = it }) }
        }
        val field = compose.onNode(hasSetTextAction())
        field.performClick()
        field.performTextInputSelection(androidx.compose.ui.text.TextRange(4))
        val app = ApplicationProvider.getApplicationContext<Application>()
        compose.runOnIdle {
            app.getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(ClipData.newPlainText("fixture", "sk-0123456789abcdefghij"))
        }
        field.performSemanticsAction(SemanticsActions.PasteText)
        compose.runOnIdle { assertEquals("left[secret retiré]s", draft) }
    }

    @Test
    fun pastingTokensBetweenWordsMasksOnlyTheClipboardMatches() {
        val composer = ComposerState(ChatDraft(text = "leftright"))
        compose.setContent {
            CairnTheme {
                BasicTextField(state = composer.field, inputTransformation = composer.review)
            }
        }
        val field = compose.onNode(hasSetTextAction())
        field.performClick()
        compose.runOnIdle {
            composer.field.edit { selection = androidx.compose.ui.text.TextRange(4) }
        }
        val app = ApplicationProvider.getApplicationContext<Application>()
        val one = "sk-0123456789abcdefghij"
        val two = "sk-proj-0123456789abcdefghij"
        compose.runOnIdle {
            app.getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(ClipData.newPlainText("fixture", "$one Task-abcdefghijklmnop $two"))
        }
        field.performSemanticsAction(SemanticsActions.PasteText)
        field.assertTextContains("left⟦masqué 1⟧ Task-abcdefghijklmnop ⟦masqué 2⟧right")
        compose.runOnIdle {
            assertFalse(composer.draft(null).text.contains(one))
            assertFalse(composer.draft(null).text.contains(two))
        }
    }

    @OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
    @Test
    fun editorUndoAndRedoNeverRestoreAPrivateValueOrItsApproval() {
        val composer = ComposerState(ChatDraft())
        compose.setContent {
            CairnTheme {
                Column {
                    BasicTextField(state = composer.field, inputTransformation = composer.review)
                    SensitiveDraftReview(composer, enabled = true)
                }
            }
        }
        val value = "ghp_0123456789abcdefghij"
        compose.onNode(hasSetTextAction()).performTextInput(value)
        val marker = compose.runOnIdle {
            hiddenMarker.matchEntire(composer.text)!!.value.also {
                composer.review.include(it, composer.text)
            }
        }
        compose.runOnIdle {
            assertTrue(composer.field.undoState.canUndo)
            composer.field.undoState.undo()
        }
        compose.runOnIdle {
            assertEquals("", composer.text)
            assertTrue(composer.field.undoState.canRedo)
            composer.field.undoState.redo()
        }
        compose.runOnIdle {
            assertEquals(marker, composer.text)
            assertFalse(composer.review.included(marker, composer.text))
            assertEquals(marker, composer.review.forDelivery(composer.text, composer.text))
        }
    }

    @Test fun pastedImageJoinsTheAttachmentsAndIsSentWithTheMessage() = conversation(false)

    @Test fun resendingAnUnconfirmedImageKeepsTheDraft() = conversation(true)

    @Test fun aSecondUploadLocksTheWholeAttachmentTray() = conversation(false, delayed = true)

    @Test open fun reviewedVisualsSendFlattenedPixelsOnly() = conversation(false, visual = true)

    @Test
    fun aPrivateQuestionStopsTheMicrophoneAndLeavesReviewInTheComposer() {
        val voice = VoiceDraft("project", null, null, "draft", 5)
        var questions by mutableStateOf(emptyList<String>())
        var stops = 0
        voice.stopLocal = { stops++ }
        compose.setContent { StopVoiceWhenCovered(voice, questions, covered = false) }
        compose.runOnIdle {
            assertEquals(VoicePhase.Listening, voice.phase)
            questions = listOf("private")
        }
        compose.runOnIdle {
            assertEquals(1, stops)
            assertEquals(VoicePhase.Transcribing, voice.phase)
            assertEquals(5, voice.position)
        }
    }

    @Test
    fun consecutiveSensitivePastesAreReviewedBeforeSending() = conversation(false, sensitive = true)

    @Test
    fun restoringEarlierTextDoesNotRestorePlaintextConsent() =
        conversation(false, sensitive = true, undo = true)

    private fun conversation(
        unconfirmed: Boolean,
        visual: Boolean = false,
        delayed: Boolean = false,
        sensitive: Boolean = false,
        undo: Boolean = false,
    ) {
        MockWebServer().use { server ->
            val app = ApplicationProvider.getApplicationContext<Application>()
            val uploads = CopyOnWriteArrayList<Pair<String, Long>>()
            val uploadedIds = CopyOnWriteArrayList<String>()
            val release = CountDownLatch(1)
            val sent = CopyOnWriteArrayList<JsonObject>()
            val copies = CopyOnWriteArrayList<ByteArray>()
            val agent = mainAgentFixture("Agent principal")
            val execution = succeededExecutionFixture(agent)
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
                            return throttledFrameResponse(frame)
                        }
                        if (
                            request.method == "PUT" &&
                                path.startsWith(
                                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/attachments/"
                                )
                        ) {
                            val id = path.substringAfterLast('/')
                            val name = request.requestUrl!!.queryParameter("name")!!
                            uploadedIds += id
                            uploads += name to request.bodySize
                            if (delayed && uploads.size == 2)
                                check(release.await(30, TimeUnit.SECONDS))
                            if (visual) copies += request.body.readByteArray()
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
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse().setBody(body)
                    }
                }
            server.start()
            val vm = CairnViewModel(app, MemoryVault(), beaconOrigin = "")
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
            if (visual) {
                val source = Bitmap.createBitmap(200, 120, Bitmap.Config.ARGB_8888)
                source.eraseColor(Color.BLUE)
                compose.onNodeWithContentDescription("Joindre").performClick()
                compose.onNodeWithText("Dicter en français").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasTestTag("voice-lexicon") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                val vocabulary = compose.onNodeWithTag("voice-lexicon")
                vocabulary.performScrollTo().performTextInput("kerne=ghp_0123456789abcdefghij")
                compose.onNodeWithText("Secret possible.", substring = true).assertExists()
                assertEquals(
                    "",
                    vocabulary
                        .fetchSemanticsNode()
                        .config[androidx.compose.ui.semantics.SemanticsProperties.EditableText]
                        .text,
                )
                compose.onNodeWithText("Fermer").performClick()
                compose.runOnIdle {
                    vm.visualDraft =
                        VisualDraft(
                            "inaccessible",
                            null,
                            pinned = VisualFrame(source, comment = "private annotation"),
                        )
                }
                compose.onNodeWithText("Oublier la capture d’un autre brouillon…").performClick()
                compose.onNodeWithText("private annotation", substring = true).assertDoesNotExist()
                compose.onNodeWithContentDescription("Capture annotée").assertDoesNotExist()
                compose.onNodeWithText("Oublier la capture").performClick()
                compose.runOnIdle {
                    assertNull(vm.visualDraft)
                    vm.openCapture(chat.id, vm.draftScope, null, VisualFrame(source))
                }
                compose.onNodeWithText("Masquer").performClick()
                val canvas = compose.onNodeWithTag("visual-canvas").performScrollTo()
                canvas.performTouchInput {
                    down(androidx.compose.ui.geometry.Offset(1f, 1f))
                    moveTo(center)
                }
                compose.onNodeWithTag("visual-attach").assertIsNotEnabled()
                compose.onNodeWithText("Épingler pour comparer").assertIsNotEnabled()
                canvas.performTouchInput { cancel() }
                compose.onNodeWithTag("visual-attach").assertIsEnabled()
                compose.onNodeWithText("Défaire").assertIsNotEnabled()
                canvas.performTouchInput {
                    swipe(
                        androidx.compose.ui.geometry.Offset(width * 0.25f, height * 0.25f),
                        androidx.compose.ui.geometry.Offset(width * 0.75f, height * 0.75f),
                    )
                }
                compose.onNodeWithText("Défaire").assertIsEnabled()
                compose
                    .onNodeWithTag("visual-comment")
                    .performScrollTo()
                    .performTextInput("Zone cachée ghp_0123456789abcdefghij")
                compose.runOnIdle {
                    assertEquals("Zone cachée [secret retiré]", vm.visualDraft?.current?.comment)
                }
                assertTrue(uploads.isEmpty())
                compose.onNodeWithTag("visual-attach").performClick()
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithContentDescription("Retirer capture-", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertTrue(uploads.isEmpty())
                compose.onNodeWithTag("conversation-send").performClick()
                compose.waitUntil(15000) {
                    compose.onAllNodesWithText("Votre message…").fetchSemanticsNodes().isNotEmpty()
                }
                assertEquals(1, sent.size)
                val name = uploads.single().first
                assertTrue(name.matches(Regex("capture-[a-f0-9]{12}[.]png")))
                assertEquals(
                    "Capture ($name) · Zone cachée [secret retiré]",
                    sent.single()["text"]?.jsonPrimitive?.content,
                )
                assertFalse("allowSensitiveText" in sent.single())
                val png = copies.single()
                val flattened = BitmapFactory.decodeByteArray(png, 0, png.size)
                assertEquals(Color.BLUE, source.getPixel(100, 60))
                assertEquals(Color.BLACK, flattened.getPixel(100, 60))
                assertEquals(Color.BLUE, flattened.getPixel(10, 10))
                return
            }
            if (sensitive) {
                // Only the detail stream supplies this title here. Loading the target clears
                // sensitive values pasted while the composer was already visible.
                val title =
                    compose.onNodeWithContentDescription("Titre de la conversation : ${chat.title}")
                compose.waitUntil(10_000) { title.isDisplayed() }

                val field = compose.onNode(hasSetTextAction())
                val first = "ghp_0123456789abcdefghij"
                val second = "Bearer SyntheticFixture000"
                fun paste(text: String) {
                    compose.runOnIdle {
                        app.getSystemService(ClipboardManager::class.java)
                            .setPrimaryClip(ClipData.newPlainText("fixture", text))
                    }
                    field.performSemanticsAction(SemanticsActions.PasteText)
                }
                field.performClick()
                paste("before $first\n$second")
                paste(" after $first")
                field.assertTextContains("before ⟦masqué 1⟧\n⟦masqué 2⟧ after ⟦masqué 3⟧")
                compose.runOnIdle {
                    val draft = vm.chatDrafts.getValue(chat.id)
                    assertFalse(draft.toString().contains(first))
                    assertFalse(draft.toString().contains(second))
                }
                compose.onNodeWithTag("conversation-send").assertIsEnabled()
                val schedule = compose.onNodeWithContentDescription("Programmer un message")
                schedule.assertExists()
                compose.onNodeWithTag("secret-review").performClick()
                compose.onAllNodesWithText("Retirer")[0].performScrollTo().performClick()
                compose.onAllNodesWithText("Retirer")[1].performScrollTo().performClick()
                compose
                    .onNodeWithText("Ce n’est pas un secret · Inclure")
                    .performScrollTo()
                    .performClick()
                compose.onNodeWithText("Fermer").performClick()
                schedule.assertDoesNotExist()
                if (undo) {
                    val reviewed = "before \n⟦masqué 2⟧ after "
                    field.performTextReplacement(reviewed + "⟦masqué 2⟧")
                    field.performTextReplacement(reviewed)
                    schedule.assertExists()
                    compose.onNodeWithTag("conversation-send").assertIsEnabled().performClick()
                    compose.waitUntil(15000) { sent.isNotEmpty() }
                    assertEquals(reviewed.trim(), sent.single()["text"]?.jsonPrimitive?.content)
                    assertFalse("allowSensitiveText" in sent.single())
                    return
                }
                compose.onNodeWithTag("conversation-send").assertIsEnabled().performClick()
                compose.onNodeWithText("Envoyer en clair").performClick()
                compose.waitUntil(15000) { sent.isNotEmpty() }
                assertEquals(
                    "before \n$second after",
                    sent.single()["text"]?.jsonPrimitive?.content,
                )
                assertEquals(JsonPrimitive(true), sent.single()["allowSensitiveText"])
                return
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
            if (delayed) {
                val second =
                    File(image.parentFile, "second.png").apply { writeBytes(ByteArray(512)) }
                val secondUri = FileProvider.getUriForFile(app, "${app.packageName}.files", second)
                compose.waitUntil(15000) {
                    compose
                        .onAllNodes(hasSetTextAction() and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.runOnIdle {
                    app.getSystemService(ClipboardManager::class.java)
                        .setPrimaryClip(ClipData.newUri(app.contentResolver, "Second", secondUri))
                }
                field.performSemanticsAction(SemanticsActions.PasteText)
                compose.waitUntil(15000) {
                    compose
                        .onAllNodesWithContentDescription("Retirer second.png")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
            }
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasTestTag("conversation-send") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithTag("conversation-send").performClick()
            if (delayed) {
                try {
                    compose.waitUntil(15000) {
                        compose.onAllNodesWithTag("composer-attachments").fetchSemanticsNodes()
                        uploads.size == 2
                    }
                    val remove = compose.onNodeWithContentDescription("Retirer capture.png")
                    remove.assertIsNotEnabled()
                    compose.onNodeWithContentDescription("Retirer second.png").assertIsNotEnabled()
                    remove.performTouchInput { click() }
                    remove.assertExists()
                    assertTrue(sent.isEmpty())
                } finally {
                    release.countDown()
                }
            }
            // The composer empties once the message is accepted; querying it keeps the UI loop
            // running.
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Votre message…").fetchSemanticsNodes().isNotEmpty()
            }
            assertEquals(1, sent.size)
            val expected = listOf("capture.png" to 2048L)
            assertEquals(
                if (delayed) expected + ("second.png" to 512L) else expected,
                uploads.toList(),
            )
            assertEquals("Regarde cette capture", sent[0]["text"]?.jsonPrimitive?.content)
            assertEquals(
                uploadedIds.toList(),
                sent[0]["attachmentIds"]?.jsonArray?.map { it.jsonPrimitive.content },
            )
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
