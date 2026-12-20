package build.cairn.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.PathMeasure
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import build.cairn.app.data.ChatEvent
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

/**
 * What the working indicator says: the step in progress, or the last one reached. [waiting] lists
 * the background tasks an idle agent waits for; [since] is then when it began waiting.
 */
internal data class WorkingStep(
    val title: String,
    val detail: String,
    val since: Long?,
    val waiting: List<String>? = null,
    /** The agent only waits for its subagents. */
    val subagents: Boolean = false,
    /** Said only once the wait has lasted a few seconds: a short wait needs no explanation. */
    val patience: String? = null,
)

/** The background tasks an idle agent waits for, and when it announced them. */
internal data class BackgroundWait(
    val tasks: List<String>,
    val since: Long,
    val taskIds: List<String> = emptyList(),
)

/** The server's current background wait, presented with local fallback labels. */
internal fun backgroundWait(cards: List<build.cairn.app.data.TimelineCard>): BackgroundWait? {
    val notice =
        cards.asReversed().firstNotNullOfOrNull { card ->
            val content = card.content as? build.cairn.contracts.TimelineContent.C
            content?.notice?.takeIf { it.code == "backgroundTasks" && it.waitingSince != null }
        } ?: return null
    val tasks = notice.tasks.orEmpty().map { it.trim().ifEmpty { "Tâche en arrière-plan" } }
    return if (tasks.isEmpty()) null
    else BackgroundWait(tasks, checkNotNull(notice.waitingSince), notice.taskIds.orEmpty())
}

/** The indicator for an agent that only waits for its background tasks. */
internal fun waitingStep(wait: BackgroundWait): WorkingStep {
    val count = wait.tasks.size
    return WorkingStep(
        if (count == 1) "En attente d’une tâche en arrière-plan"
        else "En attente de $count tâches en arrière-plan",
        wait.tasks.joinToString(" · "),
        wait.since,
        waiting = wait.tasks,
    )
}

/**
 * The agent's current step since the latest user message: an in-progress action is named with its
 * command or files; before its first step the agent is thinking, and between steps it is working.
 * How the engine starts is not the person's concern: a message not delivered yet opens a turn of
 * its own at [awaitingSince], and a turn still waiting for a free slot only says so once that wait
 * lasts.
 */
internal fun workingStep(
    events: List<ChatEvent>,
    agent: String,
    fallbackStart: Long?,
    cards: List<build.cairn.app.data.TimelineCard> = emptyList(),
    awaitingSince: Long? = null,
    queued: Boolean = false,
): WorkingStep {
    val name = agent.ifBlank { "L’agent" }
    val patience = if (queued) "En attente d’une place libre" else null
    if (awaitingSince != null)
        return WorkingStep("$name réfléchit", "", awaitingSince, patience = patience)
    val turnStart = events.indexOfLast { it.type == "chat.user" }
    val turn = if (turnStart >= 0) events.drop(turnStart + 1) else events
    // Timed from when the person sent the message, as before its delivery.
    val opening = events.getOrNull(turnStart)
    val since =
        (opening?.payload?.get("createdAt") as? JsonPrimitive)?.longOrNull?.takeIf { it > 0 }
            ?: opening?.createdAt?.takeIf { it > 0 }
            ?: fallbackStart
    // Subagent steps belong to their subagent; the agent's own latest step decides.
    val subagents = subagentTimeline(events)
    val latestEvent = turn.lastOrNull {
        it.timeline != true &&
            (it.id in subagents.anchors ||
                (it.id !in subagents.captured && presentActivity(it).kind != ActivityKind.NOTICE))
    }
    val working =
        turn.mapNotNull { subagents.anchors[it.id] }.filter { it.state == SubagentState.RUNNING }
    if (latestEvent != null && latestEvent.id in subagents.anchors && working.isNotEmpty())
        return WorkingStep(
            if (working.size == 1) "En attente d’un sous-agent"
            else "En attente de ${working.size} sous-agents",
            working.joinToString(" · ") { it.name },
            since,
            subagents = true,
        )

    val latest = latestEvent?.let(::presentActivity)
    return when {
        latest == null -> {
            val request = cards.indexOfLast {
                it.content is build.cairn.contracts.TimelineContent.A
            }
            val replied =
                cards.drop(request + 1).any {
                    it.content is build.cairn.contracts.TimelineContent.B
                }
            WorkingStep(
                if (replied) "$name travaille" else "$name réfléchit",
                "",
                since,
                patience = patience,
            )
        }
        latest.isRunning() &&
            turn.none {
                it.id > latestEvent.id && it.chatId == latestEvent.chatId && it.endsPreviousCalls()
            } -> WorkingStep(latest.title, latest.command.ifBlank { latest.subtitle }, since)
        else -> WorkingStep("$name travaille", "", since)
    }
}

/**
 * Whether the agent is actively streaming a reply at the tail of the conversation. Any activity
 * following a reply, or a message the user just sent, hands the tail back to the working indicator,
 * matching the web feed.
 */
internal fun isStreamingReply(
    timeline: List<TimelineEntry>,
    active: Boolean,
    hasSending: Boolean = false,
): Boolean {
    if (!active || hasSending) return false
    val last = timeline.lastOrNull { it.files.isEmpty() } ?: return false
    return last.message &&
        (last.card?.content as? build.cairn.contracts.TimelineContent.B)?.state == "running"
}

/** Seconds precision for the live indicator: "45 s", "2 min 14 s", "1 h 05". */
internal fun liveElapsed(start: Long?, now: Long = System.currentTimeMillis()): String {
    if (start == null || start <= 0) return ""
    val seconds = ((now - start).coerceAtLeast(0) / 1000)
    return when {
        seconds < 60 -> "$seconds s"
        seconds < 3600 -> "${seconds / 60} min ${(seconds % 60).toString().padStart(2, '0')} s"
        else -> "${seconds / 3600} h ${((seconds % 3600) / 60).toString().padStart(2, '0')}"
    }
}

/** The current time, refreshed every second for elapsed-time labels. */
@Composable
internal fun rememberNow(key: Any?): Long {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(key) {
        while (true) {
            now = System.currentTimeMillis()
            delay(1000)
        }
    }
    return now
}

/**
 * "Souffle": a breathing halo, a light sweep across the current step and the elapsed time.
 * Animations follow the system animation scale, so they stop when motion is turned off. "Veille"
 * replaces it while the agent only waits for its background tasks.
 */
@Composable
internal fun WorkingIndicator(
    step: WorkingStep,
    modifier: Modifier = Modifier,
    /** The reply is being written: only the row's action stays visible. */
    quiet: Boolean = false,
    action: (@Composable () -> Unit)? = null,
) {
    if (step.waiting != null) {
        WaitingIndicator(step, step.waiting, modifier, action)
        return
    }
    val now = rememberNow(step.since)
    val primary = MaterialTheme.colorScheme.primary
    val transition = rememberInfiniteTransition(label = "working")
    val ring by
        transition.animateFloat(
            0f,
            1f,
            infiniteRepeatable(tween(1600, easing = FastOutSlowInEasing)),
            label = "ring",
        )
    val breath by
        transition.animateFloat(
            0.92f,
            1.06f,
            infiniteRepeatable(tween(800, easing = FastOutSlowInEasing), RepeatMode.Reverse),
            label = "breath",
        )
    val sweep by
        transition.animateFloat(
            -520f,
            1040f,
            infiniteRepeatable(tween(1400, easing = LinearEasing)),
            label = "sweep",
        )
    val elapsed = liveElapsed(step.since, now)
    val base = MaterialTheme.colorScheme.onSurface
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        val presence by animateFloatAsState(if (quiet) 0f else 1f, tween(200), label = "presence")
        Row(
            Modifier.weight(1f)
                .graphicsLayer { alpha = presence }
                .testTag("agent-working")
                .clearAndSetSemantics {
                    if (!quiet) {
                        contentDescription =
                            listOf(step.title, step.detail)
                                .filter { it.isNotBlank() }
                                .joinToString(" : ")
                        liveRegion = LiveRegionMode.Polite
                    }
                },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) {
                Canvas(Modifier.fillMaxSize()) {
                    val radius = size.minDimension / 2
                    drawCircle(
                        primary.copy(alpha = 0.35f * (1 - ring)),
                        radius * (0.55f + 0.45f * ring),
                        style = Stroke(2.dp.toPx()),
                    )
                    drawCircle(primary.copy(alpha = 0.12f), radius * 0.62f)
                }
                Box(
                    Modifier.size(20.dp).scale(breath).clip(CircleShape).background(primary),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        CairnIcons.Steer,
                        null,
                        Modifier.size(11.dp),
                        tint = MaterialTheme.colorScheme.onPrimary,
                    )
                }
            }
            Spacer(Modifier.width(10.dp))
            // As tall as title and detail together: the title alone stays centred on the halo,
            // and the detail line opens under it without changing the row's height.
            Column(
                Modifier.weight(1f).heightIn(min = 40.dp),
                verticalArrangement = Arrangement.Center,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    androidx.compose.animation.Crossfade(
                        step.title,
                        Modifier.weight(1f, fill = false),
                        animationSpec = tween(160),
                        label = "working phase",
                    ) { title ->
                        Text(
                            "$title…",
                            style =
                                MaterialTheme.typography.titleSmall.copy(
                                    brush =
                                        Brush.linearGradient(
                                            listOf(
                                                base.copy(alpha = 0.55f),
                                                base,
                                                base.copy(alpha = 0.55f),
                                            ),
                                            start = Offset(sweep - 170f, 0f),
                                            end = Offset(sweep + 170f, 0f),
                                        )
                                ),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (action != null && elapsed.isNotBlank()) {
                        Spacer(Modifier.width(6.dp))
                        Text(
                            "· $elapsed",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                        )
                    }
                }
                // A short wait needs no explanation: its reason appears once the wait lasts.
                val patience = step.patience?.takeIf { step.detail.isBlank() }
                var patient by remember(patience, step.since) { mutableStateOf(false) }
                LaunchedEffect(patience, step.since) {
                    if (patience != null) {
                        delay(4000)
                        patient = true
                    }
                }
                val detail = step.detail.ifBlank { if (patient) patience.orEmpty() else "" }
                // The last detail stays while its line closes.
                val lastDetail = remember { arrayOf("") }
                if (detail.isNotBlank()) lastDetail[0] = detail
                AnimatedVisibility(
                    detail.isNotBlank(),
                    enter = fadeIn(tween(180)) + expandVertically(tween(220)),
                    exit = fadeOut(tween(140)) + shrinkVertically(tween(220)),
                ) {
                    Text(
                        lastDetail[0],
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = if (step.detail.isNotBlank()) FontFamily.Monospace else null,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            if (action == null && elapsed.isNotBlank()) {
                Spacer(Modifier.width(8.dp))
                Text(
                    elapsed,
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        if (action != null) {
            Spacer(Modifier.width(4.dp))
            Box(Modifier.withoutLineHeight()) { action() }
        }
    }
}

private const val SHOWN_TASKS = 3

/**
 * "Veille": the agent finished responding and only waits for its background tasks. A slow dashed
 * ring and a calm dot replace the breath, so a long wait reads as a process running rather than an
 * agent thinking for hours. The time counts from the start of the wait.
 */
@Composable
private fun WaitingIndicator(
    step: WorkingStep,
    tasks: List<String>,
    modifier: Modifier,
    action: (@Composable () -> Unit)? = null,
) {
    val now = rememberNow(step.since)
    val transition = rememberInfiniteTransition(label = "waiting")
    val turn by
        transition.animateFloat(
            0f,
            360f,
            infiniteRepeatable(tween(9000, easing = LinearEasing)),
            label = "turn",
        )
    val glow by
        transition.animateFloat(
            0.35f,
            1f,
            infiniteRepeatable(tween(1200, easing = FastOutSlowInEasing), RepeatMode.Reverse),
            label = "glow",
        )
    val ring = MaterialTheme.colorScheme.outline.copy(alpha = 0.7f)
    val accent = MaterialTheme.colorScheme.primary
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val resumes =
        if (tasks.size == 1) "L’agent reprend quand elle se termine."
        else "L’agent reprend quand elles se terminent."
    val elapsed = liveElapsed(step.since, now)
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
        Row(
            Modifier.weight(1f).testTag("agent-waiting").clearAndSetSemantics {
                contentDescription = "${step.title} : ${step.detail}. $resumes"
                liveRegion = LiveRegionMode.Polite
            },
            verticalAlignment = Alignment.Top,
        ) {
            Box(Modifier.size(36.dp), contentAlignment = Alignment.Center) {
                // The ring turns in the draw phase, so the slow rotation never recomposes the row.
                Canvas(Modifier.fillMaxSize().graphicsLayer { rotationZ = turn }) {
                    val stroke = 1.5.dp.toPx()
                    drawCircle(
                        ring,
                        size.minDimension / 2 - 2.dp.toPx() - stroke / 2,
                        style =
                            Stroke(
                                stroke,
                                pathEffect =
                                    PathEffect.dashPathEffect(
                                        floatArrayOf(3.dp.toPx(), 3.dp.toPx())
                                    ),
                            ),
                    )
                }
                Box(
                    Modifier.size(20.dp)
                        .clip(CircleShape)
                        .background(MaterialTheme.colorScheme.surfaceVariant),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        CairnIcons.Terminal,
                        null,
                        Modifier.size(11.dp),
                        tint = MaterialTheme.colorScheme.onSurface,
                    )
                }
            }
            Spacer(Modifier.width(10.dp))
            Column(Modifier.weight(1f).padding(top = 2.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        step.title,
                        Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurface,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (action != null && elapsed.isNotBlank()) {
                        Spacer(Modifier.width(6.dp))
                        Text(
                            "· $elapsed",
                            style = MaterialTheme.typography.labelMedium,
                            color = muted,
                            maxLines = 1,
                        )
                    }
                }
                FlowRow(
                    Modifier.padding(top = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    tasks.take(SHOWN_TASKS).forEach { task ->
                        WaitingTask {
                            Box(
                                Modifier.size(6.dp)
                                    .clip(CircleShape)
                                    .background(accent.copy(alpha = glow))
                            )
                            Spacer(Modifier.width(6.dp))
                            Text(
                                task,
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    if (tasks.size > SHOWN_TASKS)
                        WaitingTask {
                            Text(
                                "+${tasks.size - SHOWN_TASKS}",
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurface,
                            )
                        }
                }
                Text(
                    resumes,
                    Modifier.padding(top = 6.dp),
                    style = MaterialTheme.typography.labelSmall,
                    color = muted,
                )
            }
            if (action == null && elapsed.isNotBlank()) {
                Spacer(Modifier.width(8.dp))
                Text(
                    elapsed,
                    Modifier.padding(top = 2.dp),
                    style = MaterialTheme.typography.labelMedium,
                    color = muted,
                )
            }
        }
        if (action != null) {
            Spacer(Modifier.width(4.dp))
            action()
        }
    }
}

/** A background task pill of the "Veille" indicator. */
@Composable
private fun WaitingTask(content: @Composable RowScope.() -> Unit) {
    Row(
        Modifier.clip(CircleShape)
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
            .border(1.dp, MaterialTheme.colorScheme.outlineVariant, CircleShape)
            .padding(horizontal = 8.dp, vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        content = content,
    )
}

/**
 * List avatar of an agent at work, as on the web: a comet with a glowing head travels along the
 * edge of the avatar over a faint outline that breathes. The ring itself stays still, so the
 * rounded square never appears to spin. Follows the system animation scale like the conversation
 * indicator.
 */
@Composable
internal fun WorkingAvatar(name: String, key: String, size: Dp, harness: String? = null) {
    val primary = MaterialTheme.colorScheme.primary
    val transition = rememberInfiniteTransition(label = "avatar-working")
    val travel by
        transition.animateFloat(
            0f,
            1f,
            infiniteRepeatable(tween(1800, easing = LinearEasing)),
            label = "orbit",
        )
    val glow by
        transition.animateFloat(
            0.09f,
            0.22f,
            infiniteRepeatable(tween(900, easing = FastOutSlowInEasing), RepeatMode.Reverse),
            label = "glow",
        )
    val ring = remember { Path() }
    val measure = remember { PathMeasure() }
    val piece = remember { Path() }
    // The ring overflows the avatar so working rows stay aligned with the others.
    Box(Modifier.size(size).testTag("chat-working-avatar"), contentAlignment = Alignment.Center) {
        Canvas(Modifier.requiredSize(size + 8.dp)) {
            val stroke = 2.dp.toPx()
            val inset = stroke / 2
            val corner = CornerRadius((size * 0.3f + 4.dp).toPx())
            ring.reset()
            // Clockwise, like the web orbit.
            ring.addRoundRect(
                RoundRect(inset, inset, this.size.width - inset, this.size.height - inset, corner),
                Path.Direction.Clockwise,
            )
            drawPath(ring, primary.copy(alpha = glow), style = Stroke(stroke))
            measure.setPath(ring, false)
            val length = measure.length
            val head = travel * length
            val tail = length * 0.4f
            // The comet's tail fades and thins behind its head, following the corners exactly.
            val steps = 24
            for (index in 0 until steps) {
                val start = head - tail * (index + 1) / steps
                val end = head - tail * index / steps
                val fade = 1f - index.toFloat() / steps
                piece.reset()
                when {
                    end <= 0f -> measure.getSegment(start + length, end + length, piece, true)
                    start < 0f -> {
                        measure.getSegment(start + length, length, piece, true)
                        measure.getSegment(0f, end, piece, true)
                    }
                    else -> measure.getSegment(start, end, piece, true)
                }
                // Flat ends keep the overlapping pieces from beading; only the head is rounded.
                drawPath(
                    piece,
                    primary.copy(alpha = fade * fade),
                    style =
                        Stroke(
                            stroke * (0.55f + 0.45f * fade),
                            cap = if (index == 0) StrokeCap.Round else StrokeCap.Butt,
                        ),
                )
            }
            // A soft halo marks the head of the comet.
            val position = measure.getPosition(head)
            drawCircle(
                Brush.radialGradient(
                    listOf(primary.copy(alpha = 0.55f), primary.copy(alpha = 0f)),
                    position,
                    stroke * 3.2f,
                ),
                stroke * 3.2f,
                position,
            )
            drawCircle(primary, stroke * 0.9f, position)
        }
        AgentAvatar(name, key, size, harness = harness)
    }
}

/** "En cours" followed by three dots rising in a wave. */
@Composable
internal fun WorkingLabel(text: String, modifier: Modifier = Modifier) {
    val transition = rememberInfiniteTransition(label = "label-working")
    val phase by
        transition.animateFloat(
            0f,
            1f,
            infiniteRepeatable(tween(1200, easing = LinearEasing)),
            label = "wave",
        )
    val color = MaterialTheme.colorScheme.primary
    Row(
        modifier.semantics(mergeDescendants = true) {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text, style = MaterialTheme.typography.bodySmall, color = color, maxLines = 1)
        Spacer(Modifier.width(5.dp))
        Canvas(Modifier.size(18.dp, 10.dp).clearAndSetSemantics {}) {
            val radius = 1.6.dp.toPx()
            repeat(3) { index ->
                // Each dot lifts in turn, then rests for the remainder of the cycle.
                val local = ((phase - index * 0.18f) % 1f + 1f) % 1f
                val lift =
                    if (local < 0.4f) kotlin.math.sin(local / 0.4f * Math.PI).toFloat() else 0f
                drawCircle(
                    color.copy(alpha = 0.45f + 0.55f * lift),
                    radius,
                    Offset(
                        radius + index * (size.width - 2 * radius) / 2,
                        size.height - radius - lift * (size.height - 2 * radius),
                    ),
                )
            }
        }
    }
}
