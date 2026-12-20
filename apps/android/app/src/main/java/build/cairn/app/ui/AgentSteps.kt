@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

private const val STEP_PAGE_SIZE = 30
private const val MAX_READS_PER_STEP = 30

/** What the folded summary says; a change crossfades it in place. */
private data class StepSummary(val sentence: String, val count: Int, val failures: Int)

/** Freeze the last visible page while the collapsed summary returns to the latest calls. */
private data class StepPage(
    val rows: List<AgentStep>,
    val start: Int,
    val end: Int,
    val total: Int,
    val updates: Int,
)

/** One line of the agent's timeline; consecutive reads fold into a single step. */
internal data class AgentStep(
    val items: List<ActivityPresentation>,
    val title: String,
    val detail: String,
) {
    val lead
        get() = items.first()

    /** The step's lead call, or for a notice without one, what it says. */
    val id
        get() = lead.stepId

    val failed
        get() = items.any { it.failed }

    val running
        get() = items.any { it.isRunning() }

    val stopped
        get() = items.any { it.state == SubagentState.STOPPED.label }
}

// Do not regroup a pinned page or turn an interruption into a successful completion.
private fun AgentStep.forRun(active: Boolean): AgentStep {
    if (active || !running) return this
    return copy(
        items =
            items.map {
                if (it.isRunning()) it.copy(state = SubagentState.STOPPED.label) else it
            }
    )
}

private val ActivityPresentation.stepId
    get() = callId.takeIf { it > 0 }?.let { "call:$it" } ?: "notice:$eventId:$title"

internal fun ActivityPresentation.isRunning() = state == "En cours" && !failed

private fun ActivityPresentation.changedFiles(): List<String> =
    (item?.get("changes") as? JsonArray).orEmpty().mapNotNull {
        ((it as? JsonObject)?.get("path") as? JsonPrimitive)?.content?.substringAfterLast('/')
    }

internal fun ActivityKind.glyph(): ImageVector =
    when (this) {
        ActivityKind.COMMAND,
        ActivityKind.OUTPUT -> CairnIcons.Terminal
        ActivityKind.READ -> CairnIcons.File
        ActivityKind.FILES -> CairnIcons.Pencil
        ActivityKind.BROWSE -> CairnIcons.Folder
        ActivityKind.SEARCH -> CairnIcons.Search
        ActivityKind.PLAN -> CairnIcons.Check
        ActivityKind.THINKING -> CairnIcons.Spark
        ActivityKind.TOOL -> CairnIcons.Plug
        ActivityKind.NOTICE -> CairnIcons.Clock
        ActivityKind.FOLDED -> CairnIcons.Layers
    }

/** "A lu 2 fichiers, cherché 1 fois, modifié 2 fichiers, lancé 1 commande". */
internal fun actionSentence(items: List<ActivityPresentation>): String {
    fun count(value: Int, one: String, many: String) =
        if (value == 1) one else many.replace("#", value.toString())
    val parts = mutableListOf<String>()
    // A folded run counts its calls by kind, without telling reads from other commands.
    fun folded(vararg kinds: String) =
        items.sumOf { item -> kinds.sumOf { item.folded?.kinds?.get(it) ?: 0L } }.toInt()
    val reads =
        items.filter { it.kind == ActivityKind.READ }.sumOf { it.paths.size.coerceAtLeast(1) }
    if (reads > 0) parts += count(reads, "lu 1 fichier", "lu # fichiers")
    val browses = items.count { it.kind == ActivityKind.BROWSE }
    if (browses > 0)
        parts += count(browses, "parcouru les fichiers", "parcouru les fichiers # fois")
    val searches = items.count { it.kind == ActivityKind.SEARCH } + folded("web_search")
    if (searches > 0) parts += count(searches, "cherché 1 fois", "cherché # fois")
    val edits =
        items
            .filter { it.kind == ActivityKind.FILES }
            .sumOf { it.changedFiles().size.coerceAtLeast(1) } + folded("file_change")
    if (edits > 0) parts += count(edits, "modifié 1 fichier", "modifié # fichiers")
    val commands =
        items.count { it.kind == ActivityKind.COMMAND || it.kind == ActivityKind.OUTPUT } +
            folded("command_execution")
    if (commands > 0) parts += count(commands, "lancé 1 commande", "lancé # commandes")
    val tools =
        items.count { it.kind == ActivityKind.TOOL } + folded("mcp_tool_call", "collab_tool_call")
    if (tools > 0) parts += count(tools, "utilisé 1 outil", "utilisé # outils")
    if (items.any { it.kind == ActivityKind.PLAN }) parts += "mis à jour le plan"
    return when {
        parts.isNotEmpty() -> "A " + parts.joinToString(", ")
        items.any { it.kind == ActivityKind.THINKING || folded("reasoning") > 0 } -> "A réfléchi"
        else -> "Suivi de l’exécution"
    }
}

// A folded run represents both page edges until its individual calls arrive.
private fun ActivityPresentation.matchesEvent(id: Long) =
    eventId == id || folded?.first == id || id in sourceIds

/**
 * Older starts can reorder known calls. Restore their order while reading without moving new
 * arrivals or allocating a list on the normal append path.
 */
internal fun readingOrder(
    items: List<ActivityPresentation>,
    order: Map<Long, Int>,
    runs: Map<Long, Long> = emptyMap(),
): List<ActivityPresentation> {
    if (order.isEmpty()) return items
    fun position(item: ActivityPresentation) =
        order[item.eventId] ?: item.sourceIds.firstNotNullOfOrNull(order::get)
    var previous = -1
    for (item in items) {
        val index = position(item) ?: continue
        if (index < previous) {
            // The last call holds the saved slot of an unfolded run.
            // Keep the entire run in that slot when restoring the order.
            val indices = items.indices.associateBy { items[it].eventId }
            val slots = mutableListOf<List<ActivityPresentation>>()
            var first = 0
            while (first < items.size) {
                val last = runs[items[first].eventId]?.let(indices::get) ?: first
                val end = maxOf(first, last) + 1
                slots.add(items.subList(first, end))
                first = end
            }
            val known =
                slots
                    .filter { position(it.last()) != null }
                    .sortedBy { position(it.last()) }
                    .iterator()
            return slots.flatMap { if (position(it.last()) == null) it else known.next() }
        }
        previous = index
    }
    return items
}

// Read steps use nonnegative page indices. Keep outside reads separate
// without splitting the calls inside an unfolded run.
private const val FOLD_START = -1
private const val FOLD_END = -2

private fun sameReadStep(left: Int?, right: Int?): Boolean {
    if (left == FOLD_END || right == FOLD_START) return false
    return left.takeUnless { it == FOLD_START } == right.takeUnless { it == FOLD_END }
}

/** Capture at most one page. Older starts can reorder parallel calls, including both edges. */
internal fun pageMembers(page: List<AgentStep>): Map<Long, Int?> {
    val members = hashMapOf<Long, Int?>()
    page.forEachIndexed { index, step ->
        for (item in step.items) {
            val run = item.folded
            if (run != null) {
                members[run.first] = FOLD_START
                members[item.eventId] = FOLD_END
            } else {
                members[item.eventId] =
                    if (item.kind == ActivityKind.READ && !step.failed && !step.running) index
                    else null
            }
        }
    }
    return members
}

/** Retain the selected cards in order when earlier starts split an open read step. */
internal fun sheetStep(
    selected: AgentStep,
    current: AgentStep,
    items: List<ActivityPresentation>,
): AgentStep {
    if (selected.items.size == 1) return current
    val latest = items.associateBy { it.eventId }
    return selected.copy(items = selected.items.map { latest[it.eventId] ?: it })
}

/**
 * A prepend can insert a completed parallel call without ever showing its start. Keep explicitly
 * unfolded calls between their original endpoints.
 */
internal fun pendingCalls(
    items: List<ActivityPresentation>,
    members: Map<Long, Int?>,
    hideRunning: Boolean,
    seenThrough: Long = Long.MAX_VALUE,
): List<Long> {
    if (members.isEmpty()) return emptyList()
    fun belongs(item: ActivityPresentation) =
        item.eventId in members || item.sourceIds.any(members::containsKey)
    val last = items.indexOfLast(::belongs)
    var inside = false
    var unfolding = false
    return buildList {
        for (index in 0 until last) {
            val item = items[index]
            if (belongs(item)) {
                inside = true
                unfolding = item.folded == null && members[item.eventId] == FOLD_START
            } else if (
                item.eventId > seenThrough ||
                    (inside && !unfolding) ||
                    (hideRunning && item.isRunning())
            ) {
                // An older start can move a live completion ahead of the entire page.
                add(item.sourceIds.firstOrNull() ?: item.eventId)
            }
        }
    }
}

internal data class StepRange(val start: Int, val end: Int)

/** Use the full surviving span, even if the last visible call moved to the front. */
internal fun pageRange(steps: List<AgentStep>, members: Map<Long, Int?>): StepRange {
    fun belongs(step: AgentStep) =
        step.items.any { item ->
            item.eventId in members || item.sourceIds.any(members::containsKey)
        }
    val last = steps.indexOfLast(::belongs)
    val end = if (last < 0) steps.size else last + 1
    val first = if (last < 0) 0 else steps.indexOfFirst(::belongs)
    return StepRange(maxOf(first, end - STEP_PAGE_SIZE), end)
}

internal fun agentSteps(
    items: List<ActivityPresentation>,
    membership: Map<Long, Int?> = emptyMap(),
): List<AgentStep> {
    val steps = mutableListOf<AgentStep>()
    var index = 0
    while (index < items.size) {
        val p = items[index]
        if (
            p.kind == ActivityKind.READ &&
                !p.failed &&
                !p.isRunning() &&
                p.state != SubagentState.STOPPED.label
        ) {
            var end = index
            while (
                end - index + 1 < MAX_READS_PER_STEP &&
                    end + 1 < items.size &&
                    items[end + 1].let {
                        it.kind == ActivityKind.READ &&
                            !it.failed &&
                            !it.isRunning() &&
                            it.state != SubagentState.STOPPED.label &&
                            sameReadStep(membership[items[end].eventId], membership[it.eventId])
                    }
            ) end++
            val group = items.subList(index, end + 1)
            val files = group.flatMap { it.paths }.map { it.substringAfterLast('/') }.distinct()
            steps +=
                AgentStep(
                    group.toList(),
                    if (group.size > 1) "Lire ${files.size} fichiers" else p.title,
                    files.joinToString(" · "),
                )
            index = end + 1
            continue
        }
        val detail =
            when (p.kind) {
                ActivityKind.FILES -> p.changedFiles().joinToString(" · ").ifBlank { p.subtitle }
                ActivityKind.THINKING ->
                    p.output.lineSequence().firstOrNull { it.isNotBlank() }.orEmpty()
                ActivityKind.NOTICE,
                ActivityKind.FOLDED -> p.subtitle
                else -> p.command.ifBlank { p.subtitle }
            }
        steps += AgentStep(listOf(p), p.title, detail)
        index++
    }
    return steps
}

internal fun List<AgentStep>.indexOfEvent(id: Long): Int = indexOfLast { step ->
    step.items.any { it.matchesEvent(id) }
}

/**
 * The agent's actions between two messages: a one-sentence summary that expands into a timeline.
 * While the agent works, the step in progress is left to the working indicator below.
 */
@Composable
internal fun AgentActions(
    key: String,
    presentations: List<ActivityPresentation>,
    hideRunning: Boolean,
    timelineKeys: TimelineKeys? = null,
    active: Boolean = true,
) {
    // Lazy rows may leave composition while expanded. Save just the event IDs
    // and rebuild the lookup with the rest of the saved page.
    var orderedRuns by rememberSaveable(key) { mutableStateOf<Map<Long, Long>>(emptyMap()) }
    var orderedIds by rememberSaveable(key) { mutableStateOf(longArrayOf()) }
    val order =
        remember(orderedIds) {
            buildMap { orderedIds.forEachIndexed { index, id -> put(id, index) } }
        }
    val ordered =
        remember(presentations, order, orderedRuns) {
            readingOrder(presentations, order, orderedRuns)
        }
    val shown = if (hideRunning) ordered.filter { !it.isRunning() } else ordered
    if (shown.isEmpty()) return
    var pageAnchor by rememberSaveable(key) { mutableStateOf<Long?>(null) }
    val expanded = pageAnchor != null
    var opened by rememberSaveable(key) { mutableStateOf<Long?>(null) }
    SideEffect { timelineKeys?.anchor(key, opened ?: pageAnchor, sheet = opened != null) }

    // A parallel call may finish in the middle of the page, before its last step.
    var seenThrough by rememberSaveable(key) { mutableLongStateOf(0L) }
    var pending by rememberSaveable(key) { mutableStateOf(longArrayOf()) }
    var members by rememberSaveable(key) { mutableStateOf<Map<Long, Int?>>(emptyMap()) }
    val deferred =
        remember(ordered, members, hideRunning, seenThrough) {
            pendingCalls(ordered, members, hideRunning, seenThrough)
        }
    val hidden = remember(pending, deferred) { pending.toMutableSet().also { it.addAll(deferred) } }
    if (hidden.size > pending.size) SideEffect { pending = hidden.toLongArray() }
    val listed =
        remember(shown, hidden) {
            if (hidden.isEmpty()) shown
            else
                shown.filterNot { item ->
                    item.eventId in hidden || item.sourceIds.any(hidden::contains)
                }
        }
    val updates = shown.size - listed.size
    val steps = remember(listed, members) { agentSteps(listed, members) }

    fun collapse() {
        pageAnchor = null
        pending = longArrayOf()
        members = emptyMap()
        orderedIds = longArrayOf()
        orderedRuns = emptyMap()
    }

    fun showThrough(limit: Int, source: List<AgentStep> = steps) {
        val end = minOf(limit, source.size)
        if (end == 0) {
            pending = longArrayOf()
            pageAnchor = null
            return
        }
        val page = source.subList((end - STEP_PAGE_SIZE).coerceAtLeast(0), end)
        val last = page.last().items.last()
        if (!expanded) seenThrough = presentations.maxOf { it.eventId }
        seenThrough = maxOf(seenThrough, page.maxOf { step -> step.items.maxOf { it.eventId } })
        orderedRuns =
            hashMapOf<Long, Long>().apply {
                for (item in ordered) item.folded?.let { put(it.first, item.eventId) }
            }
        orderedIds = LongArray(ordered.size) { ordered[it].eventId }
        members = pageMembers(page)
        pageAnchor = last.eventId
    }

    fun showUpdates() {
        // Keep the earliest deferred call on screen even if it finished on an earlier page.
        val refreshed = agentSteps(shown, members)
        val first = refreshed.indexOfFirst { step ->
            step.items.any { it.eventId in hidden || it.sourceIds.any(hidden::contains) }
        }
        val end = pageRange(refreshed, members).end
        val limit = if (first < 0) end else end.coerceIn(first + 1, first + STEP_PAGE_SIZE)
        pending = longArrayOf()
        showThrough(limit, refreshed)
    }

    val sentence = remember(shown) { actionSentence(shown.filter { !it.isRunning() }) }
    val failures = steps.count { it.failed }

    // Steps observed changing while the timeline is open move; a timeline opened on finished work,
    // or one that changed while folded, stays at rest.
    val moving = motionAllowed()
    // A pinned page stays still. Only the steps being read can collect motion marks.
    val (start, end) = pageRange(steps, members)
    val page = steps.subList(start, end)
    val motion = remember(key) { StepMotion(page) }
    val live = LocalLiveMoments.current
    val marks =
        remember(page, presentations, expanded, hideRunning, live, moving) {
            val hidden =
                if (hideRunning)
                    presentations.filter { it.isRunning() }.mapTo(mutableSetOf()) { it.stepId }
                else emptySet()
            motion.observe(
                page,
                open = expanded,
                animate = moving && live(),
                hiddenRunning = hidden,
            )
        }
    val turn by animateFloatAsState(if (expanded) 180f else 0f, settle(moving), label = "chevron")
    val shape = RoundedCornerShape(18.dp)
    Surface(
        shape = shape,
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column {
            Surface(
                onClick = {
                    if (expanded) collapse() else showThrough(steps.size)
                },
                color = Color.Transparent,
                modifier =
                    Modifier.testTag("agent-actions").semantics {
                        role = Role.Button
                        stateDescription = if (expanded) "Étapes affichées" else "Étapes masquées"
                    },
            ) {
                Row(
                    Modifier.fillMaxWidth()
                        .heightIn(min = 48.dp)
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (!expanded) {
                        Row(
                            Modifier.clearAndSetSemantics {},
                            horizontalArrangement = Arrangement.spacedBy((-8).dp),
                        ) {
                            shown
                                .map { it.kind }
                                .distinct()
                                .filter { it != ActivityKind.NOTICE }
                                .take(4)
                                .forEach { kind ->
                                    Box(
                                        Modifier.size(26.dp)
                                            .clip(CircleShape)
                                            .background(MaterialTheme.colorScheme.surface)
                                            .border(
                                                2.dp,
                                                MaterialTheme.colorScheme.surfaceVariant,
                                                CircleShape,
                                            ),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Icon(
                                            kind.glyph(),
                                            null,
                                            Modifier.size(13.dp),
                                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    }
                                }
                        }
                        Spacer(Modifier.width(10.dp))
                    }
                    if (
                        expanded &&
                            shown.none {
                                it.failed ||
                                    it.isRunning() ||
                                    it.state == SubagentState.STOPPED.label
                            }
                    ) {
                        Icon(
                            CairnIcons.Check,
                            null,
                            Modifier.size(17.dp).testTag("agent-actions-success"),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                        Spacer(Modifier.width(10.dp))
                    }
                    // The summary crossfades in place when a step changes what it says.
                    Crossfade(
                        StepSummary(sentence, steps.size, failures),
                        Modifier.weight(1f),
                        animationSpec = if (moving && live()) tween(QUICK_MS) else snap(),
                        label = "summary",
                    ) { (sentence, count, failures) ->
                        Column(Modifier.testTag("agent-actions-summary")) {
                            Text(
                                sentence,
                                style =
                                    if (expanded) MaterialTheme.typography.labelMedium
                                    else MaterialTheme.typography.bodyMedium,
                                color =
                                    if (expanded) MaterialTheme.colorScheme.onSurfaceVariant
                                    else MaterialTheme.colorScheme.onSurface,
                                maxLines = if (expanded) 1 else 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            // A single step is the sentence itself: only several steps or a failure
                            // need a count.
                            if (!expanded && (count > 1 || failures > 0))
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    if (count > 1)
                                        Text(
                                            "$count étapes",
                                            style = MaterialTheme.typography.labelSmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    if (failures > 0) {
                                        if (count > 1)
                                            Text(
                                                "  ·  ",
                                                style = MaterialTheme.typography.labelSmall,
                                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            )
                                        Box(
                                            Modifier.size(6.dp)
                                                .clip(CircleShape)
                                                .background(signal.attention)
                                        )
                                        Text(
                                            if (failures == 1) " 1 échec" else " $failures échecs",
                                            style = MaterialTheme.typography.labelSmall,
                                            color = signal.attention,
                                        )
                                    }
                                }
                        }
                    }
                    Icon(
                        CairnIcons.Down,
                        null,
                        Modifier.size(18.dp).rotate(turn),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            // The timeline opens and closes its height in place.
            AnimatedVisibility(expanded, enter = revealIn(moving), exit = revealOut(moving)) {
                val current = StepPage(page, start, end, steps.size, updates)
                var retained by remember { mutableStateOf(current) }
                if (expanded) SideEffect { retained = current }
                val (rows, first, limit, total, changes) = if (expanded) current else retained
                Column(
                    Modifier.testTag("agent-timeline")
                        .padding(start = 14.dp, end = 10.dp, bottom = 12.dp)
                ) {
                    val reader = LocalActivityReader.current
                    val newer = total - limit

                    // The range and its controls share one line. An arriving call
                    // must not push the step being read down by a button height.
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        if (first > 0)
                            TextButton(
                                enabled = expanded,
                                modifier = Modifier.weight(1f),
                                contentPadding = PaddingValues(horizontal = 2.dp),
                                onClick = { showThrough(first) },
                            ) {
                                Text("Précédentes", maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        if (changes > 0)
                            TextButton(
                                enabled = expanded,
                                onClick = { showUpdates() },
                                contentPadding = PaddingValues(horizontal = 2.dp),
                            ) {
                                Text("Actualiser ($changes)", maxLines = 1)
                            }
                        else
                            Text(
                                if (total == 1) "1 étape" else "${first + 1}–$limit sur ${total}",
                                style = MaterialTheme.typography.labelSmall,
                            )
                        if (newer > 0)
                            TextButton(
                                enabled = expanded,
                                modifier = Modifier.weight(1f),
                                contentPadding = PaddingValues(horizontal = 2.dp),
                                onClick = { showThrough(limit + STEP_PAGE_SIZE) },
                            ) {
                                Text(
                                    "Suivantes ($newer)",
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                    }
                    rows.forEachIndexed { index, item ->
                        val step = remember(item, active) { item.forRun(active) }
                        // A folded run of calls opens in place, as the calls it stood for.
                        val folded = step.lead.takeIf { it.folded != null }
                        key(step.id) {
                            StepRow(
                                step,
                                last = index == rows.lastIndex,
                                enabled = expanded,
                                fold = folded?.let { reader?.fold(it) },
                                marks = marks[step.id] ?: StepMarks(),
                                connector =
                                    rows.getOrNull(index + 1)?.let { marks[it.id]?.arrival },
                            ) {
                                if (pageAnchor == null) return@StepRow
                                if (folded != null) reader?.expand(folded)
                                else {
                                    members = pageMembers(rows)
                                    opened = step.lead.eventId
                                }
                            }
                        }
                    }
                    // When following the tail, the header can be several screens away.
                    if (rows.size > 1)
                        Row(
                            Modifier.fillMaxWidth().heightIn(min = 48.dp),
                            horizontalArrangement = Arrangement.Center,
                        ) {
                            if (changes > 0)
                                TextButton(
                                    enabled = expanded,
                                    modifier = Modifier.weight(1f),
                                    onClick = { showUpdates() },
                                ) {
                                    Text(
                                        "Voir les mises à jour ($changes)",
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            if (newer > 0)
                                TextButton(
                                    enabled = expanded,
                                    modifier = Modifier.weight(1f),
                                    onClick = { showThrough(total) },
                                ) {
                                    Text(
                                        "Dernières étapes ($newer)",
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            if (changes == 0 && newer == 0)
                                TextButton(enabled = expanded, onClick = { collapse() }) {
                                    Text(
                                        "Masquer les étapes",
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                        }
                }
            }
        }
    }
    opened?.let { id ->
        val index = steps.indexOfEvent(id)
        val step = steps.getOrNull(index)
        if (step == null) LaunchedEffect(id) { opened = null }
        else {
            val selected = remember(key, id) { step }
            StepSheet(sheetStep(selected, step, listed).forRun(active), index, steps.size) {
                opened = null
            }
        }
    }
}

@Composable
internal fun StepRow(
    step: AgentStep,
    last: Boolean,
    enabled: Boolean = true,
    /** A folded run being read, or that failed to be. */
    fold: Opened<Unit>? = null,
    /** The motion the step plays, observed live. */
    marks: StepMarks = StepMarks(),
    /** The step joining after this one, which draws the connector down to it. */
    connector: Int? = null,
    open: () -> Unit,
) {
    val arrival by played(marks.arrival, tween(ARRIVAL_MS, easing = ArrivalEasing))
    val drawn by played(connector, tween(ARRIVAL_MS, easing = ArrivalEasing))
    val shake by played(marks.failure, tween(BASE_MS, easing = LinearEasing))
    val pop by played(marks.finish, tween(ARRIVAL_MS, easing = SpringEasing))
    val p = step.lead
    val tint =
        when {
            step.failed || fold is Opened.Failed -> signal.attention
            step.running -> MaterialTheme.colorScheme.primary
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        }
    val detail = (fold as? Opened.Failed)?.message ?: step.detail
    val duration =
        step.items
            .singleOrNull()
            ?.durationMs
            ?.takeIf { it > 0 }
            ?.let {
                if (it < 1000) "<1 s" else liveElapsed(1, it + 1)
            }
    val status =
        when {
            fold == Opened.Loading -> "chargement…"
            fold is Opened.Failed -> "Réessayer"
            step.failed ->
                step.items
                    .firstNotNullOfOrNull { it.exitCode }
                    ?.takeIf { it != 0 }
                    ?.let { "Code $it" } ?: "Échec"
            step.running -> "en cours"
            step.stopped -> SubagentState.STOPPED.label
            else -> ""
        }
    Surface(
        onClick = open,
        enabled = enabled,
        color = Color.Transparent,
        shape = RoundedCornerShape(12.dp),
        modifier =
            Modifier.fillMaxWidth()
                .graphicsLayer {
                    // A step joining the timeline rises a few dp as it fades in.
                    alpha = arrival
                    translationY = (1f - arrival) * 6.dp.toPx()
                }
                .testTag("agent-step")
                .semantics {
                    contentDescription =
                        listOfNotNull(step.title, status, detail, duration)
                            .filter { it.isNotBlank() }
                            .joinToString(", ")
                },
    ) {
        Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(
                    Modifier.graphicsLayer {
                            // A failure shakes the mark twice; a finished step's mark pops in.
                            translationX = shakeOffset(shake).dp.toPx()
                            val scale = 0.6f + 0.4f * pop
                            scaleX = scale
                            scaleY = scale
                        }
                        .testTag("agent-step-mark")
                        .size(26.dp)
                        .clip(CircleShape)
                        .background(
                            when {
                                step.failed -> signal.attentionSoft
                                step.running -> MaterialTheme.colorScheme.primary
                                else -> MaterialTheme.colorScheme.primaryContainer
                            }
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        p.kind.glyph(),
                        null,
                        Modifier.size(13.dp),
                        tint =
                            if (step.running) MaterialTheme.colorScheme.onPrimary
                            else if (step.failed) tint else MaterialTheme.colorScheme.primary,
                    )
                }
                if (!last)
                    Box(
                        Modifier.width(2.dp)
                            .weight(1f)
                            .graphicsLayer {
                                scaleY = drawn
                                transformOrigin = TransformOrigin(0.5f, 0f)
                            }
                            .testTag("agent-step-connector")
                            .background(MaterialTheme.colorScheme.outlineVariant)
                    )
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f).padding(top = 3.dp, bottom = if (last) 2.dp else 12.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        step.title,
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (duration != null) {
                        Text(
                            duration,
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.width(8.dp))
                    }
                    if (status.isNotBlank())
                        Text(
                            status,
                            style = MaterialTheme.typography.labelSmall,
                            color = tint,
                            fontWeight = FontWeight.Bold,
                        )
                    else
                        Icon(
                            if (p.folded != null) CairnIcons.Down else CairnIcons.Check,
                            null,
                            Modifier.size(15.dp),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                }
                if (detail.isNotBlank())
                    Text(
                        detail,
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily =
                            if (p.kind == ActivityKind.THINKING || p.kind == ActivityKind.NOTICE)
                                null
                            else FontFamily.Monospace,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
            }
        }
    }
}

/** Full detail of one step: command, output, diff or structured result, and the raw source. */
@Composable
internal fun StepSheet(step: AgentStep, index: Int, total: Int, close: () -> Unit) {
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.background,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .testTag("agent-step-sheet")
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            val tint =
                when {
                    step.failed -> signal.attention
                    step.running -> MaterialTheme.colorScheme.primary
                    else -> MaterialTheme.colorScheme.onSurfaceVariant
                }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.size(40.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(
                            if (step.failed) signal.attentionSoft
                            else MaterialTheme.colorScheme.surfaceVariant
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(step.lead.kind.glyph(), null, Modifier.size(20.dp), tint = tint)
                }
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text(step.title, style = MaterialTheme.typography.titleMedium)
                    Text(
                        listOfNotNull(
                                when {
                                    step.failed -> "Échec"
                                    step.stopped -> SubagentState.STOPPED.label
                                    else -> step.lead.state
                                },
                                step.items
                                    .firstNotNullOfOrNull { it.exitCode }
                                    ?.takeIf { step.failed }
                                    ?.let { "code $it" },
                                "étape ${index + 1} sur $total",
                            )
                            .joinToString(" · "),
                        style = MaterialTheme.typography.labelMedium,
                        color = tint,
                    )
                }
                ActionIcon("Fermer", CairnIcons.Close, onClick = close)
            }
            step.items.forEachIndexed { position, p ->
                if (step.items.size > 1) {
                    if (position > 0)
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                    Text(p.title, style = MaterialTheme.typography.titleSmall)
                }
                if (p.subtitle.isNotBlank() && p.kind == ActivityKind.NOTICE)
                    Text(
                        p.subtitle,
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                ActivityDetails(p) { shown ->
                    if (shown.output.isNotBlank()) CopyButton("Copier la sortie", shown.output)
                    AdvancedSource(shown.raw)
                }
            }
        }
    }
}
