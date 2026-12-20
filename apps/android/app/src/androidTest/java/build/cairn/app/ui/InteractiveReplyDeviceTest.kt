package build.cairn.app.ui

import android.content.ClipboardManager
import android.os.Debug
import android.os.SystemClock
import android.util.Log
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import build.cairn.app.data.ReplyDrafts
import build.cairn.app.data.TimelineCard
import build.cairn.contracts.TimelineContent
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class InteractiveReplyDeviceTest {
    @get:Rule val compose = createComposeRule()

    private val cases by lazy {
        val assets = InstrumentationRegistry.getInstrumentation().context.assets
        Json.parseToJsonElement(assets.open("cases.json").bufferedReader().use { it.readText() })
            .jsonArray
            .map { it.jsonObject }
    }

    private fun fixture(name: String): String =
        cases.single { it.string("name") == name }.string("source")

    @Test
    fun compareAndRestoreScenarioInExpandedView() {
        val content = "```cairn-ui\n" + fixture("CI 0") + "\n```"
        var handoff = ""
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    AgentReply(content, false, "example" to "entry", drafts) { handoff = it }
                }
            }
        }
        await("18 min")
        compose.onNodeWithText("Garder un scénario").performScrollTo().performClick()
        compose.onNodeWithText("Parallel").performScrollTo().performClick()
        await("14 min")
        compose.onNodeWithText("Agrandir").performScrollTo().performClick()
        await("Retour à la conversation")
        compose.onNodeWithText("Annuler").performScrollTo().performClick()
        await("18 min")
        compose.onNodeWithText("Rétablir").performScrollTo().performClick()
        await("14 min")
        compose.onNodeWithText("Dupliquer").performScrollTo().performClick()
        await("18 min")
        assertTrue(handoff.isEmpty())
        compose.onNodeWithText("Vérifier et exporter").performScrollTo().performClick()
        compose
            .onNodeWithText("Ajouter la réponse structurée au brouillon")
            .performScrollTo()
            .performClick()
        compose.waitUntil(10000) { handoff.contains("\"blockId\":\"ci\"") }
        assertTrue(handoff.contains("18 min"))
    }

    @Test
    fun sharedEvaluatorCorpus() = runBlocking {
        val assets = InstrumentationRegistry.getInstrumentation().targetContext.assets
        for (case in cases) {
            val request = JsonObject(case.filterKeys { it == "source" || it == "values" })
            val output = requireNotNull(ReplyRuntime.evaluate(assets, request))
            for ((field, expected) in case.getValue("expect").jsonObject) {
                assertEquals(case.string("name") + " / " + field, expected, output[field])
            }
        }
        val unicode = "Équipe ⛵ 🧑‍💻"
        val output = ReplyRuntime.evaluate(assets, buildJsonObject { put("text", unicode) })
        assertEquals(unicode, output?.items("parts")?.single()?.string("text"))
    }

    @Test
    fun workspaceProgramCallsTheEvaluatorInQuickJs() = runBlocking {
        val assets = InstrumentationRegistry.getInstrumentation().targetContext.assets
        val source =
            """{"version":1,"id":"quote","summary":"Quote","nodes":[{"kind":"number","id":"qty","label":"Quantity","value":2,"min":1,"max":10}]}"""
        val block = buildJsonObject {
            put("id", "quote")
            put("revision", "r")
            put("source", source)
            put("values", JsonObject(emptyMap()))
            put("scenarios", JsonArray(emptyList()))
            put("anchor", "")
            put("draft", "Quote\nQuantity: 2")
            put("valid", true)
        }
        fun input(event: String, model: JsonObject, response: JsonObject? = null) =
            buildJsonObject {
                put("event", event)
                put("model", model)
                put("block", block)
                put("owner", true)
                put("chat", "chat")
                put("uuid", "00000000-0000-4000-8000-000000000001")
                put("now", 1_700_000_000_000)
                put("fr", true)
                if (response != null) put("response", response)
            }
        val opened =
            requireNotNull(ReplyRuntime.workspace(assets, input("open", JsonObject(emptyMap()))))
        assertEquals(
            "list",
            opened.getValue("request").jsonObject.getValue("args").jsonObject.string("op"),
        )
        val saved = buildJsonObject {
            put("blockId", "quote")
            put("revision", 1)
            put("source", source)
            put("values", buildJsonObject { put("qty", 5) })
            put("note", "")
            put("pinned", false)
            put("updatedAt", 1_700_000_000_000)
            put("expiresAt", 1_702_592_000_000)
        }
        val book = buildJsonObject {
            put("actor", "owner")
            put("private", buildJsonArray { add(saved) })
            put("shared", JsonArray(emptyList()))
        }
        val received =
            requireNotNull(
                ReplyRuntime.workspace(
                    assets,
                    input("received", opened.getValue("model").jsonObject, book),
                )
            )
        val texts = received.items("view").map { it.string("text") }
        val tab = received.items("view").single { it.string("action") == "tab:private" }
        assertEquals("Ma vue", tab.string("text"))
        assertTrue(tab.flag("selected"))
        assertTrue(texts.any { it.startsWith("Avec modifications\nQuote\nQuantity: 5") })
    }

    private fun await(text: String) {
        compose.waitUntil(15000) {
            compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun streamingAndDraftWithNoAutomaticSubmission() {
        val text = mutableStateOf("Now\n\n```cairn-ui\n" + fixture("CI 0"))
        val drafts = ReplyDrafts()
        var received: String? = null
        val started = SystemClock.elapsedRealtime()
        val nativeStart = Debug.getNativeHeapAllocatedSize()
        compose.setContent {
            CairnTheme("dark") {
                Surface(Modifier.width(320.dp).fillMaxHeight()) {
                    Column(Modifier.verticalScroll(rememberScrollState())) {
                        AgentReply(text.value, true, "chat" to "entry", drafts) { received = it }
                    }
                }
            }
        }
        await("Préparation de la réponse interactive…")
        val pending = SystemClock.elapsedRealtime()
        compose.onNodeWithText("Ajouter au brouillon").assertDoesNotExist()
        compose.runOnIdle { text.value += "\n```" }
        await("18 min")
        val ready = SystemClock.elapsedRealtime()
        val position = compose.onNodeWithText("Parallel").fetchSemanticsNode().boundsInRoot.top
        compose.onNodeWithText("Parallel").performClick()
        await("14 min")
        val latency = SystemClock.elapsedRealtime() - ready
        val shift =
            compose.onNodeWithText("Parallel").fetchSemanticsNode().boundsInRoot.top - position
        val nativeDelta = Debug.getNativeHeapAllocatedSize() - nativeStart
        Log.i(
            "InteractiveReply",
            "pendingMs=${pending-started} controlsMs=${ready-pending} inputMs=$latency shiftPx=$shift nativeBytesDelta=$nativeDelta",
        )
        compose.runOnIdle {
            text.value =
                text.value.replace("Estimated minutes without overhead", "Updated estimate") +
                    "\n\nAfter"
        }
        await("Updated estimate")
        compose.waitUntil(10000) {
            compose
                .onAllNodes(hasText("Ajouter au brouillon") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        assertNull(received)
        compose.onNodeWithText("Ajouter au brouillon").performScrollTo().performClick()
        compose.waitUntil(10000) { received != null }
        assertTrue(received.orEmpty().contains("Updated estimate"))
        assertTrue(received.orEmpty().contains("Duration: 14 min"))
        compose.onNodeWithText("Réinitialiser").performScrollTo().performClick()
        await("18 min")
    }

    @Test
    fun tableExplorationOnNarrowScreen() {
        val content = "```cairn-ui\n" + fixture("Filtered data") + "\n```"
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    AgentReply(content, false, "chat" to "chart", drafts, null)
                }
            }
        }
        await("Build")
        compose.onNode(hasSetTextAction()).performTextInput("Tests")
        await("1 / 2 · Sélection : 0")
        compose.onNodeWithText("Build").assertDoesNotExist()
        compose.onNodeWithText("Ajouter au brouillon").assertDoesNotExist()
        compose.onNodeWithContentDescription("Ligne two").performClick()
        await("1 / 2 · Sélection : 1")
    }

    @Test
    fun sharedSelectionFiltersChartWithoutSubmitting() {
        val source =
            """
            {"version":1,"id":"report","summary":"Run times","nodes":[
              {"id":"jobs","kind":"table","label":"Logs","source":"Simulated",
               "columns":[{"id":"job","label":"Job","type":"string"},{"id":"ms","label":"Time","type":"number"}],
               "rows":[{"id":"one","cells":["Build",7]},{"id":"two","cells":["Test",4]}]},
              {"id":"trend","kind":"chart","plot":"bar","label":"Chart","from":"jobs","link":"jobs",
               "linkedFilter":true,"aggregate":{"op":"sum","column":"ms"}}
            ]}
            """
                .trimIndent()
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("dark") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    AgentReply("```cairn-ui\n$source\n```", false, "chat" to "report", drafts) {
                        fail("Editing an analysis must never submit a message")
                    }
                }
            }
        }
        await("ms · Somme · 11")
        compose.onAllNodesWithContentDescription("Ligne one").onFirst().performClick()
        await("ms · Somme · 7")
        compose.onNodeWithText("Zoom · 1×").performScrollTo().performClick()
        await("Zoom · 2×")
        compose.onAllNodesWithText("Désélectionner").onLast().performScrollTo().performClick()
        await("ms · Somme · 11")
    }

    @Test
    fun mapsTracesAndMachinesExploreLocally() {
        val source =
            """
            {"version":1,"id":"explore","summary":"Explore","nodes":[
              {"kind":"map","id":"sites","label":"Sites","source":"Simulated","features":[
                {"id":"paris","label":"Paris","shape":"point","layer":"Offices","points":[[2.35,48.86]]},
                {"id":"london","label":"London","shape":"point","layer":"Offices","points":[[-0.13,51.51]]},
                {"id":"rail","label":"Rail","shape":"path","layer":"Routes","points":[[2.35,48.86],[-0.13,51.51]]}]},
              {"kind":"trace","id":"request","label":"Request","source":"Trace 7f3","spans":[
                {"id":"get","label":"GET /items","start":0,"duration":120},
                {"id":"sql","label":"Query","start":15,"duration":80,"parent":"get","logs":["slow query"],"source":"db.rs:42"}]},
              {"kind":"machine","id":"order","label":"Order states","source":"Spec v3","states":[
                {"id":"open","label":"Open","next":["paid"]},
                {"id":"paid","label":"Paid","next":["open"]}]}
            ]}
            """
                .trimIndent()
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(360.dp).verticalScroll(rememberScrollState())) {
                    AgentReply("```cairn-ui\n$source\n```", false, "chat" to "explore", drafts) {
                        fail("Exploring must never submit a message")
                    }
                }
            }
        }
        // Map: list selection, measuring from a marker and hiding a layer.
        await("2 · London")
        compose.onNodeWithText("2 · London").performSemanticsAction(SemanticsActions.OnClick)
        // Each gesture is evaluated by QuickJS off the main thread: wait for its result.
        await("Mesurer à partir d’ici")
        compose.onNodeWithText("Mesurer à partir d’ici").performScrollTo().performClick()
        await("Effacer la distance")
        compose.onNodeWithText("1 · Paris").performSemanticsAction(SemanticsActions.OnClick)
        compose.waitUntil(10000) {
            compose
                .onAllNodesWithText("km (London)", substring = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithText("Routes").performScrollTo().performClick()
        compose.waitUntil(10000) {
            compose
                .onAllNodes(hasText("Offices") and isNotEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithText("Routes").performScrollTo().performClick()
        // The map's zoom chips come first; the trace has its own.
        compose.onAllNodesWithText("2×")[0].performScrollTo().performClick()
        // A zoom level is a radio button among the levels, and the chosen one is selected.
        compose.waitUntil(10000) {
            compose
                .onAllNodes(
                    hasText("2×") and
                        isSelected() and
                        SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)
                )
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        // Panning uses round arrow buttons named by their content description.
        compose.waitUntil(10000) {
            compose.onAllNodesWithContentDescription("Gauche").fetchSemanticsNodes().isNotEmpty()
        }

        // Trace: drill-down into the source and logs, then the flame view.
        // Rows sit in their own scrolling list, which performScrollTo cannot bring on screen
        // inside the outer column: use the accessibility click, as TalkBack would.
        compose
            .onNodeWithText("2 · Query", substring = true)
            .performSemanticsAction(SemanticsActions.OnClick)
        await("Source et journaux associés")
        compose.onNodeWithText("Source et journaux associés").performScrollTo().performClick()
        compose.waitUntil(10000) {
            compose
                .onAllNodesWithText("slow query", substring = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithText("Flammes").performScrollTo().performClick()
        await("Chaque niveau répartit la largeur du parent selon les durées relatives.")

        // Playback waits for a gesture; without animations the block says so.
        if (!android.animation.ValueAnimator.areAnimatorsEnabled())
            await("Animations réduites · Avance manuelle")

        // Machine: transitions follow the declared next states.
        compose.onNode(hasText("Paid") and hasClickAction()).performScrollTo().performClick()
        compose.waitUntil(10000) {
            compose
                .onAllNodes(hasText("Open") and hasClickAction())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onAllNodes(hasText("Paid") and hasClickAction()).assertCountEquals(0)
    }

    @Test
    fun excerptNavigationPreparesARevisionBoundQuestionLocally() {
        val content = "```cairn-ui\n" + fixture("Review inspection snapshots") + "\n```"
        val drafts = ReplyDrafts()
        var received: String? = null
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    AgentReply(content, false, "chat" to "inspect", drafts) { received = it }
                }
            }
        }
        await("6 · run")
        compose.onNodeWithText("6 · run").performScrollTo().performClick()
        await("src/run.ts#L6-L6 · run()")
        compose
            .onAllNodesWithText("Interroger sur la sélection")
            .onFirst()
            .performScrollTo()
            .performClick()
        await("Préparer une question")
        assertNull(received)
        compose.onNodeWithText("Préparer une question").performScrollTo().performClick()
        compose.waitUntil(10000) { received != null }
        assertTrue(received.orEmpty().contains("audit · "))
        assertTrue(received.orEmpty().contains("src/run.ts#L6-L6"))
    }

    @Test
    fun focusedPreviewPausesTailAndReadOnlyCopyUsesAuthoredText() {
        val source =
            """{"version":1,"id":"calc","summary":"Cost estimate","nodes":[{"kind":"input","label":"Notes","id":"notes"}]}"""
        val content = "Before\n\n```cairn-ui\n$source\n```\n\nAfter"
        val card =
            TimelineCard(
                1,
                "chat",
                TimelineContent.B(itemId = "reply", state = "done", text = content),
                1,
                "entry",
                1,
                1,
                1,
                1,
                1,
            )
        val drafts = ReplyDrafts()
        var following by mutableStateOf(true)
        var tail by mutableStateOf(false)
        compose.setContent {
            val list = rememberLazyListState()
            val rendering = remember { MarkdownRendering() }
            val gesture = rememberHistoryFollowGesture(list, following) { following = it }
            FollowHistoryTail(
                list,
                following,
                tail,
                rendering,
                gesture,
                lastContentIndex = if (tail) 1 else 0,
            )
            CairnTheme("dark") {
                CompositionLocalProvider(
                    LocalReplyInteraction provides gesture::pauseForReply,
                    LocalMarkdownRendering provides rendering,
                ) {
                    LazyColumn(
                        Modifier.width(320.dp).height(480.dp).historyFollowGesture(gesture),
                        state = list,
                    ) {
                        item("entry") {
                            Column {
                                AgentReply(content, false, "chat" to "entry", drafts, null)
                                MessageActions(card, false) { fail("read only") }
                            }
                        }
                        if (tail) item("tail") { Spacer(Modifier.height(750.dp)) }
                    }
                }
            }
        }
        await("Notes")
        val field = compose.onNode(hasSetTextAction())
        compose.runOnIdle { assertTrue(following) }
        field.performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.RequestFocus)
        field.assertIsFocused()
        compose.runOnIdle { assertFalse(following) }
        field.performTextInput("My private change")
        compose.runOnIdle { tail = true }
        field.assertIsFocused().assertIsDisplayed()
        compose.onNodeWithText("Ajouter au brouillon").assertDoesNotExist()
        compose.onNodeWithText("Voir la source").performScrollTo().performClick()
        compose.onNodeWithText(source).assertExists()
        compose.onNodeWithContentDescription("Copier le message").performScrollTo().performClick()
        compose.waitUntil(10000) {
            compose
                .onAllNodesWithContentDescription("Message copié")
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        val clipboard =
            InstrumentationRegistry.getInstrumentation()
                .targetContext
                .getSystemService(ClipboardManager::class.java)
        val copied = clipboard.primaryClip!!.getItemAt(0).text.toString()
        assertTrue(
            copied.contains("Before") &&
                copied.contains("Cost estimate") &&
                copied.contains("After")
        )
        assertFalse(
            copied.contains("My private change") ||
                copied.contains("cairn-ui") ||
                copied.contains("version")
        )
    }

    @Test
    fun expandingRetainsLocalGallerySearch() {
        val content =
            """```cairn-ui
{"version":1,"id":"choices","summary":"Choose","nodes":[{"id":"gallery","kind":"select","format":"gallery","label":"Cities","options":[{"id":"paris","label":"Paris"},{"id":"london","label":"London"}]}]}
```"""
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    AgentReply(content, false, "chat" to "cities", drafts, null)
                }
            }
        }
        await("London")
        compose.onNode(hasSetTextAction()).performTextInput("Par")
        compose.onNodeWithText("London").assertDoesNotExist()
        compose.onNodeWithText("Agrandir").performScrollTo().performClick()
        await("Retour à la conversation")
        compose.onNode(hasSetTextAction()).assertTextContains("Par")
        compose.onNodeWithText("Retour à la conversation").performClick()
        await("Agrandir")
        compose.onNode(hasSetTextAction()).assertTextContains("Par")
    }

    @Test
    fun expandingADenseGridKeepsUnappliedPaste() {
        val rows = (1..30).joinToString(",") { """{"id":"item$it","cells":[$it]}""" }
        val content =
            """```cairn-ui
{"version":1,"id":"grid","summary":"Sheet","nodes":[{"kind":"table","id":"cost","label":"Costs","source":"Example","columns":[{"id":"qty","type":"number","editable":true,"label":"Quantity"}],"rows":[$rows]}]}
```"""
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    AgentReply(content, false, "chat" to "sheet", drafts, null)
                }
            }
        }
        await("Coller ou remplir les cellules")
        compose.onNodeWithText("Coller ou remplir les cellules").performScrollTo().performClick()
        val editor = compose.onNode(hasSetTextAction() and hasText("Tabulations", substring = true))
        editor.performScrollTo().performTextInput("1234")
        compose.onNodeWithText("Agrandir").performScrollTo().performClick()
        await("Retour à la conversation")
        editor.assertTextContains("1234")
        compose.onNodeWithText("Retour à la conversation").performClick()
        await("Agrandir")
        editor.assertTextContains("1234")
    }

    @Test
    fun recycledRowRejectsEditsForAnIncompatibleField() {
        val original =
            """{"version":1,"id":"survey","summary":"Survey","nodes":[{"kind":"input","label":"Notes","id":"answer"}]}"""
        val message = "```cairn-ui\n$original\n```"
        var content by mutableStateOf(message)
        val drafts = ReplyDrafts()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.width(320.dp).verticalScroll(rememberScrollState())) {
                    if (content.isNotEmpty())
                        AgentReply(content, false, "chat" to "entry", drafts, null)
                }
            }
        }
        await("Notes")
        compose.onNode(hasSetTextAction()).performTextInput("Old answer")
        compose.runOnIdle { content = "" }
        compose.onNode(hasSetTextAction()).assertDoesNotExist()
        val key = ReplyDrafts.Key("chat", "entry", "survey")
        compose.runOnIdle {
            assertEquals(original, drafts[key]?.source)
            assertEquals("Old answer", drafts[key]?.edits?.string("answer"))
            content = message.replace("Notes", "City")
        }
        await("La réponse a changé. Champs réinitialisés · answer")
        await("City")
        compose.onNodeWithText("Old answer").assertDoesNotExist()
        compose.runOnIdle {
            assertEquals(original.replace("Notes", "City"), drafts[key]?.source)
            assertTrue(drafts[key]?.edits?.isEmpty() == true)
        }
    }
}
