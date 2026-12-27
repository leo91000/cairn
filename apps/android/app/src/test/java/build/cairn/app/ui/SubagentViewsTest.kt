package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.PressInteraction
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.ChatEvent
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SubagentViewsTest {
    @get:Rule val compose = createComposeRule()

    private var serial = 0L

    private fun item(type: String, body: JsonObjectBuilder.() -> Unit): ChatEvent {
        val id = ++serial
        return ChatEvent(
            id = id,
            createdAt = System.currentTimeMillis() - 60_000 + id * 1000,
            type = type,
            text = "",
            payload = kotlinx.serialization.json.JsonObject(mapOf("item" to buildJsonObject(body))),
            chatId = "chat",
        )
    }

    private fun subagent(type: String, name: String, body: JsonObjectBuilder.() -> Unit = {}) =
        item(type) {
            put("id", name)
            put("type", "subagent")
            put("name", name)
            put("agent_type", "Explore")
            put("prompt", "Audit the $name code paths and report what changed.")
            put("status", "in_progress")
            body()
        }

    private val events =
        listOf(
            subagent("item.started", "Webhooks"),
            subagent("item.started", "Billing tests"),
            item("item.completed") {
                put("id", "grep")
                put("type", "command_execution")
                put("command", "rg -n webhook crates")
                put("exit_code", 0)
                put("parent_id", "Webhooks")
            },
            item("item.started") {
                put("id", "read")
                put("type", "command_execution")
                put("command", "cat crates/api/src/webhook.rs")
                put("status", "in_progress")
                put("parent_id", "Webhooks")
            },
            item("item.completed") {
                put("id", "note")
                put("type", "subagent_message")
                put("text", "Found three handlers.")
                put("parent_id", "Webhooks")
            },
            subagent("item.completed", "Billing tests") {
                put("status", "completed")
                put("result", "All billing tests pass.")
                put("duration_ms", 4200)
                put("tokens", 1510)
            },
        )

    private val team = fixtureEntries(events, chat = true).single().agents

    @Test
    fun `a team lists its subagents and opens one's full activity`() {
        // A subagent's steps are read when it opens: here, from the same events.
        val source =
            object : ActivitySource {
                override suspend fun content(chatId: String, eventId: Long) = events.first {
                    it.id == eventId
                }

                override suspend fun activity(
                    chatId: String,
                    after: Long,
                    before: Long,
                    parentIds: List<String>?,
                    finishedFrom: Long?,
                ): build.cairn.app.data.OpenedActivity {
                    val steps = events.filter {
                        it.id > after && it.item().string("parent_id") in parentIds.orEmpty()
                    }
                    return build.cairn.app.data.OpenedActivity(
                        steps,
                        steps.lastOrNull()?.id ?: after,
                    )
                }
            }
        compose.setContent {
            val scope = rememberCoroutineScope()
            val reader = remember { ActivityReader(source, scope) }
            CairnTheme("light") {
                CompositionLocalProvider(LocalActivityReader provides reader) {
                    Column(
                        Modifier.background(MaterialTheme.colorScheme.background).padding(16.dp)
                    ) {
                        SubagentTeam(team, active = true, identity = "team")
                    }
                }
            }
        }
        compose.onNodeWithText("2 sous-agents").assertIsDisplayed()
        compose.onNodeWithText("1 en cours").assertIsDisplayed()
        compose.onNodeWithText("1 terminé").assertIsDisplayed()
        compose.onNodeWithText("All billing tests pass.").assertIsDisplayed()
        compose.onAllNodesWithTag("subagent").assertCountEquals(2)
        compose.screenshot("subagent-team")

        compose.onAllNodesWithTag("subagent")[0].performClick()
        compose.onNodeWithTag("subagent-sheet").assertIsDisplayed()
        compose.onNodeWithText("Consigne", substring = true).assertIsDisplayed()
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("subagent-steps").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText("Rechercher dans les fichiers").assertIsDisplayed()
        compose.onNodeWithText("Lire webhook.rs").assertIsDisplayed()
        compose.onNodeWithText("Dernier message").assertIsDisplayed()
        // The message itself renders through Markwon's TextView, outside Compose semantics.
        compose.screenshot("subagent-sheet")

        // Subagents started together share the sheet as tabs.
        compose
            .onNode(
                hasText("Billing tests") and hasAnyAncestor(hasTestTag("subagent-sheet")),
                useUnmergedTree = true,
            )
            .performClick()
        compose.onNodeWithText("Rapport").assertIsDisplayed()
        compose.waitUntil(5000) {
            compose
                .onAllNodesWithText("Ce sous-agent n’a signalé aucune étape.")
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithText("Ce sous-agent n’a signalé aucune étape.").assertIsDisplayed()
    }

    @Test
    fun `a short prompt that wraps past three lines can expand and collapse`() {
        val prompt = List(3) { "W".repeat(40) }.joinToString("\n")
        val agent = team.last().copy(prompt = prompt)
        compose.setContent {
            CairnTheme("light") { SubagentSheet(listOf(listOf(agent)), agent.id, false, {}, {}) }
        }

        compose.onNodeWithText("Tout afficher").performClick()
        compose.onNodeWithText("Réduire").performClick()
        compose.onNodeWithText("Tout afficher").assertIsDisplayed()
    }

    @Test
    fun `a failed prompt and report read can retry their shared event without reloading steps`() {
        val full = events.last()
        val agent =
            team
                .last()
                .copy(
                    prompt = "Audit…",
                    result = "All…",
                    promptEvent = full.id,
                    resultEvent = full.id,
                )
        val source =
            object : ActivitySource {
                var details = 0
                var steps = 0

                override suspend fun content(chatId: String, eventId: Long): ChatEvent {
                    assertEquals(full.id, eventId)
                    if (++details == 1) error("Offline")
                    return full
                }

                override suspend fun activity(
                    chatId: String,
                    after: Long,
                    before: Long,
                    parentIds: List<String>?,
                    finishedFrom: Long?,
                ): build.cairn.app.data.OpenedActivity {
                    steps++
                    return build.cairn.app.data.OpenedActivity(emptyList(), after)
                }
            }
        compose.setContent {
            val scope = rememberCoroutineScope()
            val reader = remember { ActivityReader(source, scope) }
            CairnTheme("light") {
                CompositionLocalProvider(LocalActivityReader provides reader) {
                    SubagentSheet(listOf(listOf(agent)), agent.id, false, {}, {})
                }
            }
        }

        compose.waitUntil(5_000) {
            compose
                .onAllNodesWithText("Ce sous-agent n’a signalé aucune étape.")
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNodeWithText("Détails indisponibles · Offline").assertIsDisplayed()
        compose.onNodeWithText("Consigne · Audit…").assertIsDisplayed()
        compose.onNodeWithText("Réessayer").performClick()
        compose.onNodeWithText("Consigne · ${team.last().prompt}").assertIsDisplayed()
        compose.onNodeWithText("Réessayer").assertDoesNotExist()
        compose.runOnIdle {
            assertEquals(2, source.details)
            assertEquals(1, source.steps)
        }
    }

    @Test
    fun `a finished team folds and its subagents show as stopped once the run ended`() {
        compose.setContent {
            CairnTheme("light") { SubagentTeam(team, active = false, identity = "team") }
        }
        compose.onNodeWithText("1 terminé").assertIsDisplayed()
        compose.onNodeWithText("1 arrêté").assertIsDisplayed()
        compose.onAllNodesWithTag("subagent").assertCountEquals(0)
        compose.onNodeWithText("2 sous-agents").performClick()
        compose.onAllNodesWithTag("subagent").assertCountEquals(2)
    }

    @Test
    fun `the bar folds into one button on phones and opens the working subagent`() {
        var opened: String? = null
        compose.setContent {
            CairnTheme("light") {
                Column(
                    Modifier.background(MaterialTheme.colorScheme.background)
                        .padding(vertical = 16.dp)
                ) {
                    SubagentBar(team, active = true) { opened = it }
                }
            }
        }
        compose.onNodeWithText("1 sous-agent").assertIsDisplayed()
        compose.screenshot("subagent-bar")
        compose
            .onNodeWithContentDescription("1 sous-agent au travail. Ouvrir leur activité")
            .performClick()
        assertEquals(team.first().id, opened)
    }

    private inner class PhoneBar {
        val opened = mutableListOf<String>()
        var queued by mutableStateOf(false)

        init {
            compose.setContent {
                CairnTheme("light") {
                    Column(
                        Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background),
                        verticalArrangement = Arrangement.Bottom,
                    ) {
                        SubagentBar(team, active = true) { opened += it }
                        // The queue strip opens the composer below the bar and pushes it up.
                        if (queued) Spacer(Modifier.height(72.dp))
                        Spacer(Modifier.height(56.dp))
                    }
                }
            }
        }

        val button =
            compose.onNodeWithContentDescription("1 sous-agent au travail. Ouvrir leur activité")
    }

    @Test
    fun `a press on the bar opens once even when a queued message moves it before release`() {
        val bar = PhoneBar()
        val button = bar.button
        button.performClick()
        button.performSemanticsAction(SemanticsActions.OnClick)
        assertEquals(listOf(team.first().id, team.first().id), bar.opened)

        val pressedTop = button.getBoundsInRoot().top
        button.performTouchInput { down(center) }
        bar.queued = true
        compose.waitForIdle()
        assertNotEquals(pressedTop, button.getBoundsInRoot().top)
        // The finger jitters where the button was, then lifts.
        button.performTouchInput {
            moveBy(Offset(0f, 2f))
            up()
        }
        assertEquals(3, bar.opened.size)

        // As with Compose's tap, a press that leaves the unmoved button and comes back opens
        // nothing, however short the excursion.
        val slop = compose.onRoot().fetchSemanticsNode().layoutInfo.viewConfiguration.touchSlop
        button.performTouchInput {
            down(center)
            moveTo(Offset(centerX, -slop / 2f))
            moveTo(center)
            up()
        }
        assertEquals(3, bar.opened.size)

        // A press dragged away from both positions opens nothing, even when it comes back.
        button.performTouchInput {
            down(center)
            moveBy(Offset(0f, -height * 4f))
            up()
        }
        button.performTouchInput {
            down(center)
            moveBy(Offset(0f, -height * 4f))
            moveTo(center)
            up()
        }
        assertEquals(3, bar.opened.size)
    }

    @Test
    fun `a press near the bar's edge opens when it lifts just past it, moved or not`() {
        val bar = PhoneBar()
        val button = bar.button

        // As with Compose's tap, a lift just past the unmoved edge still counts.
        button.performTouchInput {
            down(Offset(centerX, height - 2f))
            // The lift itself lands there, with no move event before it.
            updatePointerTo(0, Offset(centerX, height + 3f))
            up()
        }
        assertEquals(1, bar.opened.size)

        // Pressed near the top edge, then the button moves up and the finger drifts a few pixels
        // past where that edge was: still within touch slop of the press, so it opens.
        val before = button.getBoundsInRoot().top
        button.performTouchInput { down(Offset(centerX, 2f)) }
        bar.queued = true
        compose.waitForIdle()
        val moved = with(compose.density) { (before - button.getBoundsInRoot().top).toPx() }
        assertTrue(moved > 0f)
        button.performTouchInput {
            moveTo(Offset(centerX, moved - 3f))
            up()
        }
        assertEquals(2, bar.opened.size)
    }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `a chip opens from the edge of its minimum touch target`() {
        val opened = mutableListOf<String>()
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.background(MaterialTheme.colorScheme.background)) {
                    SubagentBar(team, active = true) { opened += it }
                }
            }
        }
        // The chip draws 40dp tall inside the 48dp touch target its Surface reserves.
        val chip = compose.onAllNodesWithTag("subagent-chip")[0]
        val band = with(compose.density) { 2.dp.toPx() }
        chip.performTouchInput { click(Offset(centerX, -band)) }
        chip.performTouchInput { click(Offset(centerX, height + band)) }
        assertEquals(2, opened.size)

        // A tap that starts on the chip and drifts into the band still opens it.
        chip.performTouchInput {
            down(Offset(centerX, 1f))
            moveTo(Offset(centerX, -band))
            up()
        }
        assertEquals(3, opened.size)
    }

    private fun mountChipRow(open: (String) -> Unit): SemanticsNodeInteraction {
        val many =
            fixtureEntries(
                    (1..12).map { subagent("item.started", "Agent number $it") },
                    chat = true,
                )
                .single()
                .agents
        compose.setContent {
            CairnTheme("light") {
                Column(Modifier.background(MaterialTheme.colorScheme.background)) {
                    SubagentBar(many, active = true, open = open)
                }
            }
        }
        return compose.onNode(
            SemanticsMatcher.keyIsDefined(SemanticsProperties.HorizontalScrollAxisRange)
        )
    }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `swiping the chip row or stopping its fling opens no chip`() {
        val opened = mutableListOf<String>()
        val row = mountChipRow { opened += it }
        fun scrolled() =
            row.fetchSemanticsNode().config[SemanticsProperties.HorizontalScrollAxisRange].value()
        // A point on the chip nearest the row's middle, in the row's coordinates.
        fun chipNearMiddle(): Offset {
            val bounds = row.fetchSemanticsNode().boundsInRoot
            val chip =
                compose
                    .onAllNodesWithTag("subagent-chip")
                    .fetchSemanticsNodes()
                    .map { it.boundsInRoot }
                    .filter { it.width > 0f && it.left >= bounds.left && it.right <= bounds.right }
                    .minBy { kotlin.math.abs(it.center.x - bounds.center.x) }
            return Offset(chip.center.x - bounds.left, chip.center.y - bounds.top)
        }

        row.performTouchInput {
            swipeLeft(startX = right - 2f, endX = centerX, durationMillis = 400)
        }
        compose.waitForIdle()
        assertNotEquals(0f, scrolled())
        assertEquals(emptyList<String>(), opened)

        // A quick fling keeps the row moving; the tap that stops it opens nothing.
        compose.mainClock.autoAdvance = false
        row.performTouchInput {
            swipeLeft(startX = right - 2f, endX = left + 2f, durationMillis = 50)
        }
        compose.mainClock.advanceTimeBy(32)
        val flinging = scrolled()
        compose.mainClock.advanceTimeBy(32)
        assertNotEquals(flinging, scrolled())
        val tap = chipNearMiddle()
        row.performTouchInput { click(tap) }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertEquals(emptyList<String>(), opened)

        // Once the row has settled, a tap on a chip opens it.
        val settled = chipNearMiddle()
        row.performTouchInput { click(settled) }
        assertEquals(1, opened.size)
    }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `a chip clipped by the row still opens when a tap drifts past the row's edge`() {
        val opened = mutableListOf<String>()
        val row = mountChipRow { opened += it }
        val bounds = row.fetchSemanticsNode().boundsInRoot
        val clipped =
            compose
                .onAllNodesWithTag("subagent-chip")
                .fetchSemanticsNodes()
                .map { it.boundsInRoot }
                .single { kotlin.math.abs(it.right - bounds.right) < 1f && it.width > 6f }
        val y = clipped.center.y - bounds.top
        row.performTouchInput {
            down(Offset(width - 3f, y))
            moveTo(Offset(width + 5f, y))
            up()
        }
        assertEquals(
            0f,
            row.fetchSemanticsNode().config[SemanticsProperties.HorizontalScrollAxisRange].value(),
        )
        assertEquals(1, opened.size)
    }

    @Composable
    private fun RecordPressInteractions(
        source: MutableInteractionSource,
        seen: MutableList<String>,
    ) {
        LaunchedEffect(source) {
            source.interactions.collect {
                seen +=
                    when (it) {
                        is PressInteraction.Press -> "press"
                        is PressInteraction.Release -> "release"
                        is PressInteraction.Cancel -> "cancel"
                        else -> "other"
                    }
            }
        }
    }

    @Test
    fun `press feedback completes only when the press opens`() {
        val interactions = MutableInteractionSource()
        val seen = mutableListOf<String>()
        var opened = 0
        var queued by mutableStateOf(false)
        var wide by mutableStateOf(false)
        compose.setContent {
            RecordPressInteractions(interactions, seen)
            CairnTheme("light") {
                Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.Bottom) {
                    Surface(onClick = { opened++ }, interactionSource = interactions) {
                        Box(
                            Modifier.pressSurvivingMoves(interactions) { opened++ }
                                .size(if (wide) 210.dp else 200.dp, 48.dp)
                                .testTag("probe")
                        )
                    }
                    if (queued) Spacer(Modifier.height(72.dp))
                    Spacer(Modifier.height(56.dp))
                }
            }
        }
        val probe = compose.onNodeWithTag("probe", useUnmergedTree = true)
        val slop = compose.onRoot().fetchSemanticsNode().layoutInfo.viewConfiguration.touchSlop

        // An unmoved lift just past the edge opens, as with Compose's tap.
        probe.performTouchInput {
            down(Offset(centerX, height - 2f))
            updatePointerTo(0, Offset(centerX, height + 3f))
            up()
        }
        compose.waitForIdle()
        assertEquals(1, opened)
        assertEquals(listOf("press", "release"), seen)

        // A short excursion off the unmoved control cancels.
        probe.performTouchInput {
            down(center)
            moveTo(Offset(centerX, -slop / 2f))
            moveTo(center)
            up()
        }
        compose.waitForIdle()
        assertEquals(1, opened)
        assertEquals(listOf("press", "release", "press", "cancel"), seen)

        // A control that grows in place has not moved: a short excursion still cancels.
        probe.performTouchInput { down(Offset(centerX, height - 2f)) }
        wide = true
        compose.waitForIdle()
        probe.performTouchInput {
            moveTo(Offset(centerX, height + slop / 2f))
            up()
        }
        compose.waitForIdle()
        wide = false
        compose.waitForIdle()
        assertEquals(1, opened)
        assertEquals(listOf("press", "release", "press", "cancel", "press", "cancel"), seen)

        // A moved control's lift outside both positions cancels too.
        probe.performTouchInput { down(center) }
        queued = true
        compose.waitForIdle()
        probe.performTouchInput {
            updatePointerTo(0, Offset(centerX, -height * 4f))
            up()
        }
        compose.waitForIdle()
        assertEquals(1, opened)
        assertEquals(
            listOf("press", "release", "press", "cancel", "press", "cancel", "press", "cancel"),
            seen,
        )
    }

    @Test
    fun `inside a scroll container the press shows only once it is not a scroll`() {
        val interactions = MutableInteractionSource()
        val seen = mutableListOf<String>()
        compose.setContent {
            RecordPressInteractions(interactions, seen)
            CairnTheme("light") {
                Surface(onClick = {}, interactionSource = interactions) {
                    Box(
                        Modifier.pressSurvivingMoves(interactions, inScrollContainer = true) {}
                            .size(200.dp, 48.dp)
                            .testTag("probe")
                    )
                }
            }
        }
        val probe = compose.onNodeWithTag("probe", useUnmergedTree = true)
        compose.mainClock.autoAdvance = false
        probe.performTouchInput { down(center) }
        compose.mainClock.advanceTimeBy(20)
        assertEquals(emptyList<String>(), seen)
        compose.mainClock.advanceTimeBy(android.view.ViewConfiguration.getTapTimeout().toLong())
        assertEquals(listOf("press"), seen)
        probe.performTouchInput { up() }
        compose.mainClock.advanceTimeByFrame()
        assertEquals(listOf("press", "release"), seen)
    }

    @Test
    fun `an older teammate preserves a collapsed team's scroll anchor and fold choice`() {
        val older =
            listOf(
                item("item.completed") {
                    put("id", "older-message")
                    put("type", "agent_message")
                    put("text", "Earlier reply")
                },
                subagent("item.started", "Earlier"),
            )
        val recent = listOf(subagent("item.started", "Review"))
        val keys = TimelineKeys()
        var entries by mutableStateOf(keys.stabilize("h", fixtureEntries(recent, chat = true)))
        val original = entries.single().key
        val list = LazyListState()
        compose.setContent {
            CairnTheme("light") {
                LazyColumn(state = list, modifier = Modifier.height(320.dp)) {
                    items(entries, key = { it.key }) { entry ->
                        if (entry.agents.isNotEmpty())
                            SubagentTeam(entry.agents, active = true, identity = entry.key)
                        else Text("Earlier reply", Modifier.height(56.dp))
                    }
                    items(20) { Text("Later reply $it", Modifier.height(56.dp)) }
                }
            }
        }
        compose.onNodeWithText("1 sous-agent").performClick()
        compose.onAllNodesWithTag("subagent").assertCountEquals(0)
        compose.runOnIdle { runBlocking { list.scrollToItem(0, 8) } }
        compose.runOnIdle {
            entries = keys.stabilize("h", fixtureEntries(older + recent, chat = true))
        }
        compose.onNodeWithText("2 sous-agents").assertIsDisplayed()
        compose.onAllNodesWithTag("subagent").assertCountEquals(0)
        compose.runOnIdle {
            assertEquals(1, list.firstVisibleItemIndex)
            assertEquals(8, list.firstVisibleItemScrollOffset)
            assertEquals(original, list.layoutInfo.visibleItemsInfo.first().key)
        }
    }

    /** The team once the webhooks subagent reported a failure. */
    private val reported =
        fixtureEntries(
                events +
                    subagent("item.completed", "Webhooks") {
                        put("status", "failed")
                        put("result", "The handler panicked.")
                    },
                chat = true,
            )
            .single()
            .agents

    @Composable
    private fun Reporting(agents: List<Subagent>) {
        CairnTheme("light") {
            Column(Modifier.background(MaterialTheme.colorScheme.background)) {
                SubagentTeam(agents, active = true, identity = "team")
                SubagentBar(agents, active = true) {}
            }
        }
    }

    /** The webhooks subagent's pill in the team and its dot in the bar, as shown now. */
    private fun marks() =
        listOf("subagent-pill", "subagent-dot").associateWith {
            compose
                .onAllNodesWithTag(it, useUnmergedTree = true)[0]
                .captureToImage()
                .asAndroidBitmap()
        }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `a subagent that reports back while shown pops its pill and dot once`() {
        var agents by mutableStateOf(team)
        compose.setContent { Reporting(agents) }
        compose.mainClock.autoAdvance = false

        agents = reported
        compose.advanceFirstFrames()
        val moving = marks()
        compose.mainClock.advanceTimeBy(2_000)
        val rest = marks()

        moving.forEach { (mark, now) -> assertFalse(mark, now.sameAs(rest.getValue(mark))) }
    }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `a subagent shown finished rests and animations off keep a report still`() {
        val resolver =
            ApplicationProvider.getApplicationContext<android.content.Context>().contentResolver
        Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        try {
            var agents by mutableStateOf(team)
            compose.setContent { Reporting(agents) }
            compose.mainClock.autoAdvance = false

            agents = reported
            compose.advanceFirstFrames()
            val first = marks()
            compose.mainClock.advanceTimeBy(2_000)

            marks().forEach { (mark, later) ->
                assertTrue(mark, first.getValue(mark).sameAs(later))
            }
        } finally {
            Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }
    }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `a subagent already finished when shown does not pop`() {
        compose.mainClock.autoAdvance = false
        compose.setContent { Reporting(reported) }
        compose.advanceFirstFrames()
        val first = marks()
        compose.mainClock.advanceTimeBy(2_000)

        marks().forEach { (mark, later) -> assertTrue(mark, first.getValue(mark).sameAs(later)) }
    }

    @Test
    @Config(qualifiers = "w720dp-h900dp-xhdpi")
    fun `switching to an already finished subagent keeps its pill at rest`() {
        var selected by mutableStateOf(team.first().id)
        compose.setContent {
            CairnTheme("light") { SubagentSheet(listOf(team), selected, true, {}, {}) }
        }
        compose.waitForIdle()
        compose.mainClock.autoAdvance = false
        selected = team.last().id
        compose.advanceFirstFrames()
        val pill = marks().getValue("subagent-pill")
        compose.mainClock.advanceTimeBy(1000)
        assertTrue(pill.sameAs(marks().getValue("subagent-pill")))
    }
}
