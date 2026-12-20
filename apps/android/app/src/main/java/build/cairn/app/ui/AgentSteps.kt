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

internal const val MAX_ACTIVITY_GROUP_SIZE = 30

/** What the folded summary says; a change crossfades it in place. */
private data class StepSummary(val sentence: String, val count: Int, val failures: Int)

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
}

private val ActivityPresentation.stepId
    get() = callId.takeIf { it > 0 }?.let { "call:$it" } ?: "notice:$title"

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

internal fun agentSteps(items: List<ActivityPresentation>): List<AgentStep> {
    val steps = mutableListOf<AgentStep>()
    var index = 0
    while (index < items.size) {
        val p = items[index]
        if (p.kind == ActivityKind.READ && !p.failed && !p.isRunning()) {
            var end = index
            while (
                end - index + 1 < MAX_ACTIVITY_GROUP_SIZE &&
                    end + 1 < items.size &&
                    items[end + 1].let {
                        it.kind == ActivityKind.READ && !it.failed && !it.isRunning()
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

/**
 * The agent's actions between two messages: a one-sentence summary that expands into a timeline.
 * While the agent works, the step in progress is left to the working indicator below.
 */
@Composable
internal fun AgentActions(
    key: String,
    presentations: List<ActivityPresentation>,
    hideRunning: Boolean,
) {
    val shown = if (hideRunning) presentations.filter { !it.isRunning() } else presentations
    if (shown.isEmpty()) return
    var expanded by rememberSaveable(key) { mutableStateOf(false) }
    var opened by rememberSaveable(key) { mutableStateOf<Int?>(null) }
    val steps = remember(shown) { agentSteps(shown) }
    val sentence = remember(shown) { actionSentence(shown.filter { !it.isRunning() }) }
    val failures = steps.count { it.failed }

    // Steps observed changing while the timeline is open move; a timeline opened on finished work,
    // or one that changed while folded, stays at rest.
    val moving = motionAllowed()
    val motion = remember(key) { StepMotion(steps) }
    val live = LocalLiveMoments.current
    val marks =
        remember(steps, presentations, expanded, hideRunning, live, moving) {
            val hidden =
                if (hideRunning)
                    presentations.filter { it.isRunning() }.mapTo(mutableSetOf()) { it.stepId }
                else emptySet()
            motion.observe(steps, open = expanded && moving && live(), hiddenRunning = hidden)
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
                onClick = { expanded = !expanded },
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
                    if (expanded && failures == 0 && steps.none { it.running }) {
                        Icon(
                            CairnIcons.Check,
                            null,
                            Modifier.size(17.dp),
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
                Column(
                    Modifier.testTag("agent-timeline")
                        .padding(start = 14.dp, end = 10.dp, bottom = 12.dp)
                ) {
                    val reader = LocalActivityReader.current
                    steps.forEachIndexed { index, step ->
                        // A folded run of calls opens in place, as the calls it stood for.
                        val folded = step.lead.takeIf { it.folded != null }
                        key(step.id) {
                            StepRow(
                                step,
                                last = index == steps.lastIndex,
                                fold = folded?.let { reader?.fold(it) },
                                marks = marks[step.id] ?: StepMarks(),
                                connector =
                                    steps.getOrNull(index + 1)?.let { marks[it.id]?.arrival },
                            ) {
                                if (folded != null) reader?.expand(folded) else opened = index
                            }
                        }
                    }
                }
            }
        }
    }
    opened?.let { index ->
        val step = steps.getOrNull(index)
        if (step == null) LaunchedEffect(index) { opened = null }
        else StepSheet(step, index, steps.size) { opened = null }
    }
}

@Composable
internal fun StepRow(
    step: AgentStep,
    last: Boolean,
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
            else -> ""
        }
    Surface(
        onClick = open,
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
                                if (step.failed) "Échec" else step.lead.state,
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
