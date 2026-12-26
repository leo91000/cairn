package build.cairn.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.ChatWaitResume
import kotlinx.coroutines.delay
import kotlinx.serialization.json.*

private fun jobName(result: JsonObject?) = result?.get("jobResult").asObject()?.get("name").text()

/** What a conversation waits for: a timer, a plugin's condition, a delegated task or several. */
internal enum class WaitKind {
    TIMER,
    CONDITION,
    TASK,
    GROUP,
}

internal enum class WaitTone {
    OK,
    ERROR,
    WARNING,
    NEUTRAL,
}

/** [title] is a sentence for the conversation; [short] a few words for the Fil and composer. */
internal data class WaitTarget(
    val kind: WaitKind,
    val title: String,
    val short: String,
    val details: List<String>,
)

internal data class WaitOutcome(val tone: WaitTone, val title: String, val detail: String)

/** One condition of a group, as its card lists it. */
internal data class WaitMember(
    /** A delegated task or a plugin condition. */
    val kind: WaitKind,
    val title: String,
    val details: List<String>,
    /** Its result, once it has one; failures included. */
    val outcome: WaitOutcome? = null,
    /**
     * A plugin condition Cairn still checks: when it checks again, and why its last check failed.
     */
    val nextCheckAt: Long? = null,
    val lastError: String? = null,
    /** The delegated conversation, which its row opens. */
    val chatId: String? = null,
    val jobStatus: String? = null,
    val links: List<WaitLink> = emptyList(),
)

/** A durable wait the agent scheduled with `sleep` or `wait_for`, then how it ended. */
internal data class ActivityWait(
    /** Null when the condition had already completed and the agent never waited. */
    val wakeup: ChatWakeup?,
    /** What Cairn observed once the condition completed or the deadline passed. */
    val observation: JsonObject? = null,
    val observed: Boolean = false,
    /** When the conversation resumed. */
    val resumedAt: Long? = null,
    /**
     * A message or a failed turn cancelled it ("cancelled"), or another wait replaced it
     * ("replaced").
     */
    val ended: String? = null,
    /** The agent's reason, for a result that was already available: no wakeup carries it. */
    val reason: String = "",
) {
    val finished
        get() = resumedAt != null || observed
}

/** The conversation's pending wakeup, which keeps its wait card live, and how to pause it. */
internal data class LiveWait(
    val wakeup: ChatWakeup?,
    val paused: Boolean,
    val pause: () -> Unit = {},
    /** The turn that scheduled it ended successfully: only then does Cairn check its condition. */
    val settled: Boolean = true,
    /** Another action is under way, so pausing would be ignored. */
    val busy: Boolean = false,
    /** A read-only view shows the wait without pause controls. */
    val canPause: Boolean = true,
    /** Opens a delegated conversation a grouped wait waits for. */
    val openChat: ((String) -> Unit)? = null,
    /** Its result arrived while the turn that scheduled it has not ended. */
    val resume: ChatWaitResume? = null,
    /** Stops the turn that blocks the wakeup with this ID and continues with its result. */
    val resumeWait: ((String) -> Unit)? = null,
)

/**
 * A wait whose result or deadline arrived while the turn that scheduled it still runs: what the
 * card says about that turn. Only a turn without progress for a while blocks the resume, and
 * resuming it is a person's explicit choice.
 */
internal data class WaitResumeView(val title: String, val detail: String, val canResume: Boolean)

internal fun waitResumeView(
    resume: ChatWaitResume?,
    now: Long = System.currentTimeMillis(),
    paused: Boolean = false,
): WaitResumeView? =
    when (resume?.state) {
        null -> null
        "stopping" ->
            WaitResumeView(
                if (paused) "Reprise demandée" else "Arrêt du tour précédent pour reprendre",
                if (paused)
                    "Cairn conserve le résultat. L’attente reprend quand vous relancez la conversation."
                else
                    "Le résultat est conservé : la conversation reprend avec lui dès que ce tour est arrêté.",
                false,
            )
        "environment_lost" ->
            WaitResumeView(
                "L’environnement précédent est indisponible",
                "Cairn conserve l’attente et les résultats enregistrés. Un nouveau message démarre un nouvel environnement.",
                false,
            )
        "blocked" ->
            WaitResumeView(
                "Le tour précédent bloque la reprise",
                "L’attente est terminée, mais le tour qui l’a programmée ne s’est pas " +
                    "terminé et ne progresse plus depuis ${wakeTime(resume.idleSince, now)}. " +
                    "Reprendre arrête ce tour et continue avec le résultat, la même session et " +
                    "le même espace de travail.",
                true,
            )
        else ->
            WaitResumeView(
                "Prêt à reprendre · fin du tour en cours attendue",
                "Cairn conserve le résultat pour la reprise.",
                false,
            )
    }

internal val LocalLiveWait = compositionLocalOf<LiveWait?> { null }

/** A plugin's text, or empty when it gave none. */
private fun JsonElement?.text() =
    ((this as? JsonPrimitive)?.takeIf { it.isString }?.content).orEmpty()

private val tones =
    mapOf(
        "ok" to WaitTone.OK,
        "error" to WaitTone.ERROR,
        "warning" to WaitTone.WARNING,
        "neutral" to WaitTone.NEUTRAL,
    )

// Conclusions that read as a failure when a plugin result gives no wording of its own.
private val failures = setOf("failure", "failed", "error", "startup_failure", "timed_out")

// Codex names the workspace server; Claude and OpenCode prefix the tool with it.
private val workspaceWaitTool = Regex("^(?:mcp__)?cairn_workspace(?:__|_|\\.)(?:sleep|wait_for)$")

/** A tool call's arguments, which some providers record as JSON text. */
internal fun isWaitTool(item: JsonObject?): Boolean {
    val tool = item.string("tool")
    return workspaceWaitTool.matches(tool) ||
        (item.string("server") == "cairn_workspace" && tool in setOf("sleep", "wait_for"))
}

internal fun ChatEvent.wakeupPayload(): ChatWakeup? = payload?.let {
    runCatching { wireJson.decodeFromJsonElement<ChatWakeup>(JsonObject(it)) }.getOrNull()
}

/** The time of day, with the date when it is not today. */
internal fun wakeTime(at: Long, now: Long = System.currentTimeMillis()): String {
    val zone = java.time.ZoneId.systemDefault()
    val date = java.time.Instant.ofEpochMilli(at).atZone(zone)
    val today = date.toLocalDate() == java.time.Instant.ofEpochMilli(now).atZone(zone).toLocalDate()
    return java.time.format.DateTimeFormatter.ofPattern(
            if (today) "HH:mm" else "d MMM HH:mm",
            // The copy is French: so are its months.
            java.util.Locale.FRENCH,
        )
        .format(date)
}

/** Time left before a deadline, rounded up so it never reads zero early. */
internal fun timeLeft(ms: Long): String {
    if (ms <= 0) return "d’un instant à l’autre"
    val seconds = (ms + 999) / 1000
    if (seconds < 60) return "$seconds s"
    val minutes = (seconds + 59) / 60
    if (minutes < 60) return "$minutes min"
    val hours = minutes / 60
    if (hours < 24)
        return if (minutes % 60 == 0L) "$hours h" else "$hours h ${"%02d".format(minutes % 60)}"
    return "${Math.round(hours / 24.0)} j"
}

/** How long a finished wait lasted. */
internal fun waited(ms: Long): String {
    val minutes = Math.round(ms / 60_000.0)
    return if (minutes < 1) "moins d’une minute" else timeLeft(minutes * 60_000)
}

/** A group's mode, `all` or `any`; null for a single condition. */
internal fun waitGroupMode(condition: JsonObject?): String? =
    condition
        ?.takeIf { it.string("type") == "group" && it["conditions"] is JsonArray }
        ?.string("mode")
        ?.takeIf { it == "all" || it == "any" }

/** The results of a group's observation, each beside its condition. */
private fun groupResults(observation: JsonObject?): JsonArray? =
    observation?.takeIf { it.string("type") == "group" }?.get("members").asArray()

/**
 * The conditions of a group, each with its result as soon as it has one: from the final result when
 * the wait ended, otherwise from the progress Cairn records on the pending wakeup.
 */
internal fun waitMembers(
    wakeup: ChatWakeup?,
    observation: JsonObject? = null,
    retired: Boolean = false,
): List<WaitMember> {
    val final = groupResults(observation)
    val conditions: List<JsonElement> =
        wakeup?.conditionJson?.takeIf { waitGroupMode(it) != null }?.get("conditions").asArray()
            ?: final?.map { it.asObject()?.get("condition") ?: JsonNull }
            ?: return emptyList()
    // Converting the typed progress list encodes every result, including job receipts.
    val progressByIndex = wakeup?.membersJson
    return conditions.mapIndexed { index, element ->
        val condition = element.asObject()
        val progress = progressByIndex?.getOrNull(index).asObject()
        val recorded = progress?.get("observation").asObject()
        val recordedJob =
            retired &&
                condition.string("type") == "job_finished" &&
                recorded?.get("jobResult").asObject() != null
        val result =
            if (final != null && !recordedJob)
                final.getOrNull(index).asObject()?.get("result").asObject()
            else recorded
        val outcome = result?.takeIf { it.string("state").isNotEmpty() }?.let(::waitOutcome)
        if (condition.string("type") == "task_finished") {
            val chatId = condition.string("chatId")
            WaitMember(
                WaitKind.TASK,
                "Tâche déléguée",
                listOfNotNull(chatId.take(8).ifBlank { null }),
                outcome = outcome,
                chatId = chatId.ifBlank { null },
            )
        } else {
            // A plugin condition reads as its plugin words it, or by its type.
            val display = progress?.get("display").asObject()
            val job = condition.string("type") == "job_finished"
            val details =
                display
                    ?.get("details")
                    .asArray()
                    .orEmpty()
                    .map { it.text() }
                    .filter { it.isNotBlank() }
            val links = githubWaitLinks(condition, details, result)
            val githubDetails =
                links.firstOrNull()?.let { link ->
                    val sha =
                        condition.string("headSha").take(7).ifBlank {
                            details.firstOrNull { it.matches(Regex("[a-fA-F0-9]{7}")) }.orEmpty()
                        }
                    listOf(link.repository, sha).filter { it.isNotBlank() }
                }
            val title =
                display
                    ?.get("short")
                    .text()
                    .ifBlank { display?.get("title").text() }
                    .ifBlank {
                        if (job)
                            jobName(result).ifBlank {
                                "Travail ${condition.string("jobId").take(8)}"
                            }
                        else
                            condition
                                .string("type")
                                .ifBlank { "condition" }
                                .replace('_', ' ')
                                .replaceFirstChar { it.uppercase() }
                    }
            WaitMember(
                WaitKind.CONDITION,
                title,
                githubDetails ?: details,
                outcome = outcome,
                links = links,
                jobStatus = if (job) jobStatus(result, outcome) else null,
                nextCheckAt =
                    if (outcome == null)
                        (progress?.get("nextCheckAt") as? JsonPrimitive)?.longOrNull
                    else null,
                lastError =
                    if (outcome == null) progress?.get("lastError").text().ifBlank { null }
                    else null,
            )
        }
    }
}

/** A group's words: how many conditions, and whether it waits for each of them or the first. */
private fun groupTarget(mode: String, wakeup: ChatWakeup): WaitTarget {
    val members = waitMembers(wakeup)
    val count = members.size
    val received = members.count { it.outcome != null }
    return if (mode == "any")
        WaitTarget(
            WaitKind.GROUP,
            "Attente du premier de $count résultats",
            "Premier de $count résultats",
            emptyList(),
        )
    else
        WaitTarget(
            WaitKind.GROUP,
            "Attente de $count résultats",
            if (received > 0) "$received sur $count résultats" else "$count résultats",
            emptyList(),
        )
}

internal fun waitTarget(wakeup: ChatWakeup, now: Long = System.currentTimeMillis()): WaitTarget {
    val condition = wakeup.conditionJson
    val mode = waitGroupMode(condition)
    return when {
        mode != null -> groupTarget(mode, wakeup)
        condition.string("type") == "task_finished" ->
            WaitTarget(
                WaitKind.TASK,
                "Attente de la fin d’une tâche déléguée",
                "Tâche déléguée",
                emptyList(),
            )
        condition.string("type") == "job_finished" ->
            WaitTarget(
                WaitKind.CONDITION,
                wakeup.display?.title ?: "Attente de la fin du travail de fond",
                wakeup.display?.short ?: "Travail de fond",
                listOf(condition.string("jobId").take(8)),
            )
        // A plugin condition reads as its plugin words it.
        condition != null -> {
            val display = wakeup.displayJson
            WaitTarget(
                WaitKind.CONDITION,
                display?.get("title").text().ifBlank { "Attente d’une condition" },
                display?.get("short").text().ifBlank { "Condition" },
                display
                    ?.get("details")
                    .asArray()
                    .orEmpty()
                    .map { it.text() }
                    .filter {
                        it.isNotBlank()
                    },
            )
        }
        else -> {
            val at = "Reprise à ${wakeTime(wakeup.wakeAt, now)}"
            WaitTarget(WaitKind.TIMER, at, at, emptyList())
        }
    }
}

/**
 * A wait seen only in a run's history: whether it still stands is unknown, so it reads as what was
 * scheduled rather than what will happen.
 */
internal fun recordedTitle(wakeup: ChatWakeup, now: Long = System.currentTimeMillis()): String {
    val target = waitTarget(wakeup, now)
    return if (target.kind == WaitKind.TIMER) "Reprise programmée à ${wakeTime(wakeup.wakeAt, now)}"
    else "Attente programmée · ${target.short}"
}

/**
 * The live status: a timer resumes at its deadline, a condition at the latest by it. An overdue
 * wait resumes when capacity allows.
 */
internal fun waitCountdown(wakeup: ChatWakeup, now: Long = System.currentTimeMillis()): String {
    val left = wakeup.wakeAt - now
    if (left <= 0) return "Reprise imminente"
    return if (wakeup.condition != null) "${timeLeft(left)} max" else "dans ${timeLeft(left)}"
}

/**
 * The wakeup a conversation still honours: a failed or interrupted turn never resumes it, even when
 * the record lingers. A paused conversation keeps it.
 */
internal fun liveWakeup(chat: Chat?): ChatWakeup? {
    val wakeup = chat?.wakeup ?: return null
    // A goal's next turn starts at once: it is not a wait.
    if (continuesGoal(wakeup)) return null
    val status = chat.execution?.status ?: chat.status
    if (chat.lifecycle != "active") return null
    // A turn stopped to resume its wait keeps that wait.
    if (chat.waitResume?.wakeupId == wakeup.id) return wakeup
    if (status in setOf("failed", "interrupted", "cancelled")) return null
    return wakeup
}

/** Its result already arrived, or its deadline passed: it resumes as soon as capacity allows. */
internal fun waitDue(wakeup: ChatWakeup, now: Long = System.currentTimeMillis()) =
    wakeup.observation != null || wakeup.wakeAt <= now

/** The conversation header while it waits. */
internal fun waitStatus(wakeup: ChatWakeup, now: Long = System.currentTimeMillis()): String =
    when {
        continuesGoal(wakeup) -> GOAL_CONTINUES
        waitDue(wakeup, now) -> "Reprise imminente"
        wakeup.condition != null -> "Résultat attendu · ${timeLeft(wakeup.wakeAt - now)} max"
        else -> "Reprise dans ${timeLeft(wakeup.wakeAt - now)}"
    }

/** [waitStatus] for a text that stays as it is until something changes, such as a notification. */
internal fun waitDeadline(wakeup: ChatWakeup, now: Long = System.currentTimeMillis()): String =
    when {
        continuesGoal(wakeup) -> GOAL_CONTINUES
        waitDue(wakeup, now) -> "Reprise imminente"
        wakeup.condition != null -> "Résultat attendu avant ${wakeTime(wakeup.wakeAt, now)}"
        else -> "Reprise prévue à ${wakeTime(wakeup.wakeAt, now)}"
    }

/** Marker for an immediate wake-up. */

/** A plugin's words for a result, when it gave a title. */
private fun resultDisplay(observation: JsonObject): WaitOutcome? {
    val display = observation["display"].asObject() ?: return null
    val title = display["title"].text().ifBlank { null } ?: return null
    return WaitOutcome(
        tones[display["tone"].text()] ?: WaitTone.NEUTRAL,
        title,
        display["detail"].text(),
    )
}

/** What Cairn observed when a wait ended; time reached differs from an external timeout. */
internal fun waitOutcome(observation: JsonObject?): WaitOutcome {
    val state = observation.string("state")
    val finished = WaitOutcome(WaitTone.NEUTRAL, "Attente terminée", "")
    if (observation == null || state.isEmpty()) return finished
    resultDisplay(observation)?.let {
        return it
    }
    if (state == "completed" && observation.string("type") == "time")
        return WaitOutcome(WaitTone.NEUTRAL, "Échéance atteinte", "")
    groupResults(observation)?.let {
        return groupOutcome(observation, it)
    }
    if (state == "unavailable")
        return WaitOutcome(
            WaitTone.WARNING,
            "Résultat indisponible",
            observation.string("message"),
        )
    if (observation.string("type") == "job_finished") {
        val receipt = observation["jobResult"].asObject()?.get("receipt").asObject()
        val code = (receipt?.get("exitCode") as? JsonPrimitive)?.contentOrNull
        val signal = (receipt?.get("signal") as? JsonPrimitive)?.contentOrNull
        val elapsed = (receipt?.get("elapsedMs") as? JsonPrimitive)?.contentOrNull.orEmpty()
        val stopped = (receipt?.get("stopped") as? JsonPrimitive)?.booleanOrNull == true
        val timedOut = (receipt?.get("timedOut") as? JsonPrimitive)?.booleanOrNull == true
        val success = code == "0" && (signal == null || signal == "null") && !stopped && !timedOut
        val title =
            if (success) "Le travail de fond est terminé" else "Le travail de fond s’est arrêté"
        val detail =
            "Code ${code ?: signal ?: "inconnu"} · $elapsed ms\n${receipt.string("logTail")}"
        if (state != "timed_out")
            return WaitOutcome(if (success) WaitTone.OK else WaitTone.ERROR, title, detail)
        if (receipt != null)
            return WaitOutcome(
                WaitTone.WARNING,
                "Échéance atteinte sans résultat",
                "Reçu enregistré après l’échéance · $title · $detail",
            )
    }
    if (state == "timed_out")
        return WaitOutcome(WaitTone.WARNING, "Échéance atteinte sans résultat", "")
    if (observation.string("type") == "task_finished") {
        val status = observation.string("status")
        if (status == "succeeded")
            return when (observation.string("outcomeStatus")) {
                "blocked" -> WaitOutcome(WaitTone.WARNING, "Tâche bloquée", "")
                "needs_input" -> WaitOutcome(WaitTone.WARNING, "Attend votre réponse", "")
                else -> WaitOutcome(WaitTone.OK, "La tâche est terminée", "")
            }
        val title =
            when (status) {
                "failed" -> "La tâche a échoué"
                "cancelled" -> "La tâche a été annulée"
                "deleted" -> "La tâche a été supprimée"
                "interrupted" -> "La tâche a été interrompue"
                else -> "La tâche s’est arrêtée"
            }
        return WaitOutcome(
            if (status == "failed") WaitTone.ERROR else WaitTone.WARNING,
            title,
            observation.string("error"),
        )
    }
    // A plugin result without its own wording: its conclusion, when it has one.
    val conclusion = observation["conclusion"].text()
    return when {
        conclusion.isEmpty() -> finished
        conclusion == "success" -> WaitOutcome(WaitTone.OK, "Réussi", "")
        else ->
            WaitOutcome(
                if (conclusion in failures) WaitTone.ERROR else WaitTone.WARNING,
                conclusion.replace('_', ' ').replaceFirstChar { it.uppercase() },
                "",
            )
    }
}

/**
 * A group's result: the first result for `any`, every result for `all`, with the most serious tone
 * among them. Results that did not arrive before the deadline are counted, never assumed.
 */
private fun groupOutcome(observation: JsonObject, members: JsonArray): WaitOutcome {
    val received = members.mapNotNull { member ->
        member
            .asObject()
            ?.get("result")
            .asObject()
            ?.takeIf { it.string("state").isNotEmpty() }
            ?.let(::waitOutcome)
    }
    val count = members.size
    if (observation.string("state") == "timed_out")
        return WaitOutcome(
            WaitTone.WARNING,
            "Échéance atteinte",
            if (received.isEmpty()) "Aucun résultat" else "${received.size} sur $count résultats",
        )
    if (observation.string("mode") == "any")
        return received.firstOrNull()?.let {
            WaitOutcome(it.tone, "Premier résultat · ${it.title}", "")
        } ?: WaitOutcome(WaitTone.NEUTRAL, "Attente terminée", "")
    val failed = received.count { it.tone == WaitTone.ERROR }
    val warned = received.count { it.tone == WaitTone.WARNING }
    val succeeded = received.count { it.tone == WaitTone.OK }
    val tone =
        when {
            failed > 0 -> WaitTone.ERROR
            warned > 0 -> WaitTone.WARNING
            succeeded == count -> WaitTone.OK
            else -> WaitTone.NEUTRAL
        }
    return WaitOutcome(
        tone,
        "Les $count résultats sont arrivés",
        listOf(
                if (failed > 0) "$failed en échec" else "",
                if (warned > 0) "$warned à vérifier" else "",
                if (failed + warned > 0) "$succeeded réussis" else "",
            )
            .filter { it.isNotEmpty() }
            .joinToString(" · "),
    )
}

private data class WaitView(
    val tone: WaitTone?,
    val paused: Boolean,
    val icon: ImageVector,
    val title: String,
    val detail: String,
)

private fun waitIcon(kind: WaitKind) =
    when (kind) {
        WaitKind.TIMER -> CairnIcons.Hourglass
        WaitKind.CONDITION -> CairnIcons.Workflow
        WaitKind.TASK -> CairnIcons.Orbit
        WaitKind.GROUP -> CairnIcons.Layers
    }

/**
 * What a result answers, for a card that has no scheduled wakeup to name it. A plugin result only
 * names itself when its plugin gives a short wording.
 */
internal fun observedTarget(observation: JsonObject?): String =
    when {
        observation == null -> ""
        groupResults(observation) != null ->
            groupResults(observation)!!.size.let {
                if (observation.string("mode") == "any") "Premier de $it résultats"
                else "$it résultats"
            }
        observation.string("type") == "job_finished" ->
            jobName(observation).ifBlank { "Travail de fond" }
        observation.string("type") == "task_finished" -> "Tâche déléguée"
        observation.string("type") == "time" -> "Heure prévue"
        else ->
            observation["display"].asObject()?.get("short").text().ifBlank {
                if (
                    observation.string("type").isNotEmpty() ||
                        observation.string("pluginId").isNotEmpty()
                )
                    "Une condition"
                else ""
            }
    }

/** Where a wait card stands, from its history and, when known, the conversation's live state. */
internal data class WaitProgress(
    /** Its wakeup is the one the conversation still honours. */
    val current: Boolean,
    /** What Cairn observed, from the history or the pending wakeup; null before any result. */
    val observation: JsonObject?,
    /** Its result arrived or the conversation resumed. */
    val finished: Boolean,
    val replaced: Boolean,
    val cancelled: Boolean,
    val paused: Boolean,
    /** It still counts down. */
    val pending: Boolean,
    /**
     * Once its turn ended, the conversation can be paused before it resumes, even with the result
     * in.
     */
    val pausable: Boolean,
)

internal fun waitProgress(wait: ActivityWait, live: LiveWait?): WaitProgress {
    val wakeup = wait.wakeup
    val current = wakeup != null && live?.wakeup?.id == wakeup.id
    val resume = live?.resume
    val retired = current && resume?.wakeupId == wakeup?.id && resume?.state == "environment_lost"
    val liveObservation = if (current) live?.wakeup?.observationJson else null
    // Plugin condition polling records the result on the pending wakeup too, which matters when
    // its event is unloaded. Another run's result is only computed when the conversation resumes.
    // The retired card uses the current receipt summary even for a recorded resumption.
    val observation = if (wait.observed && !retired) wait.observation else liveObservation
    val waitingForTurn =
        current &&
            resume?.wakeupId == wakeup?.id &&
            (resume?.state == "waiting_for_turn" || resume?.state == "blocked")
    val finished = !waitingForTurn && (wait.finished || observation != null)
    val replaced = wait.ended == "replaced"
    // Live state, when known, is authoritative: stopping a wait leaves no event in the history.
    val cancelled = if (live != null) !current && !replaced else wait.ended == "cancelled"
    val paused = current && live?.paused == true
    return WaitProgress(
        current,
        observation,
        finished,
        replaced,
        cancelled,
        paused,
        pending = current && !paused && !finished,
        pausable =
            current && !paused && wait.resumedAt == null && live?.settled == true && live.canPause,
    )
}

/** Time left in the Fil, which refreshes every 30 s: seconds would read stale. */
internal fun waitLeft(
    wakeAt: Long,
    condition: Boolean,
    resolved: Boolean,
    now: Long = System.currentTimeMillis(),
): String {
    val left = wakeAt - now
    if (resolved || left <= 0) return "bientôt"
    if (left < 60_000) return "< 1 min"
    return if (condition) "≤ ${timeLeft(left)}" else timeLeft(left)
}

/** One card per wait in the conversation, live while it is the conversation's pending wakeup. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun WaitCard(wait: ActivityWait) {
    val live = LocalLiveWait.current
    val wakeup = wait.wakeup
    val state = waitProgress(wait, live)
    val current = state.current
    val observation = state.observation
    val finished = state.finished
    val cancelled = state.cancelled
    val paused = state.paused
    val pending = state.pending
    val pausable = state.pausable
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(pending) {
        now = System.currentTimeMillis()
        while (pending) {
            delay(1000)
            now = System.currentTimeMillis()
        }
    }
    val reason = wakeup?.reason ?: wait.reason
    // Cairn updates the pending wakeup, and its plugin's words, as it polls; the event keeps the
    // original.
    val latest = if (current) live?.wakeup else wakeup
    // A grouped wait lists its conditions: the final results once it ended, else Cairn's progress.
    val groupMode =
        waitGroupMode(latest?.conditionJson ?: wakeup?.conditionJson)
            ?: observation
                ?.takeIf { it.string("type") == "group" }
                ?.string("mode")
                ?.takeIf {
                    it == "all" || it == "any"
                }
    // Its result arrived while the turn that scheduled it still runs: that turn may block it.
    val environmentLost = current && live?.resume?.state == "environment_lost"
    val members =
        if (groupMode == null) emptyList()
        else waitMembers(latest ?: wakeup, if (finished) observation else null, environmentLost)
    val accepted = current && live?.resume?.state == "stopping"
    val resume =
        live
            ?.resume
            ?.takeIf {
                (pending || environmentLost || accepted) &&
                    wakeup != null &&
                    it.wakeupId == wakeup.id
            }
            ?.let { waitResumeView(it, now, paused) }
    val links =
        githubWaitLinks(latest?.conditionJson, latest?.display?.details.orEmpty(), observation)
    val job =
        latest?.conditionJson.string("type") == "job_finished" ||
            observation.string("type") == "job_finished"
    val receipt =
        if (job && finished && resume == null && observation?.get("jobResult") is JsonObject)
            waitOutcome(observation).detail
        else ""
    val compact = pending && resume == null && (members.isNotEmpty() || links.isNotEmpty() || job)
    var expanded by rememberSaveable(wakeup?.id) { mutableStateOf(false) }
    fun duration() =
        if (wakeup != null && wait.resumedAt != null)
            "Attente de ${waited(wait.resumedAt - wakeup.createdAt)}"
        else ""
    val view =
        when {
            environmentLost && resume != null -> {
                val outcome = observation?.let { waitOutcome(it) }
                WaitView(
                    WaitTone.WARNING,
                    false,
                    CairnIcons.Alert,
                    resume.title,
                    listOfNotNull(
                            (latest ?: wakeup)?.let { waitTarget(it, now).short },
                            outcome?.title,
                            outcome?.detail,
                            resume.detail,
                        )
                        .filter { it.isNotBlank() }
                        .joinToString(" · "),
                )
            }
            accepted && resume != null ->
                WaitView(
                    null,
                    paused,
                    if (paused) CairnIcons.Pause
                    else waitIcon(waitTarget(latest ?: wakeup!!, now).kind),
                    resume.title,
                    resume.detail,
                )
            finished && wakeup?.condition == null && observation == null ->
                WaitView(
                    WaitTone.NEUTRAL,
                    false,
                    CairnIcons.Clock,
                    "Reprise à l’heure prévue",
                    duration(),
                )
            finished -> {
                val outcome = waitOutcome(observation)
                val icon =
                    when (outcome.tone) {
                        WaitTone.OK -> CairnIcons.Check
                        WaitTone.ERROR -> CairnIcons.Close
                        WaitTone.WARNING -> CairnIcons.Alert
                        WaitTone.NEUTRAL -> CairnIcons.Clock
                    }
                val time =
                    when {
                        wakeup == null -> "Le résultat était déjà disponible"
                        wait.resumedAt != null -> duration()
                        state.replaced -> "Remplacée par un nouvel appel d’attente"
                        cancelled -> "Attente annulée"
                        paused -> "Reprise quand vous reprendrez la conversation"
                        else -> "Reprise selon la capacité disponible"
                    }
                WaitView(
                    outcome.tone,
                    false,
                    icon,
                    outcome.title,
                    // A finished card still says why, above this, and what it waited for; a
                    // timer's outcome says the latter.
                    listOf(
                            // A group's outcome counts its results already.
                            if (groupMode != null) ""
                            else if (wakeup == null) observedTarget(observation)
                            else if (wakeup.condition != null)
                                waitTarget(latest ?: wakeup, now).short
                            else "",
                            if (receipt.isEmpty()) outcome.detail else "",
                            time,
                        )
                        .filter { it.isNotBlank() }
                        .joinToString(" · "),
                )
            }
            state.replaced ->
                WaitView(
                    null,
                    true,
                    CairnIcons.Hourglass,
                    "Remplacée par un nouvel appel d’attente",
                    "",
                )
            cancelled -> WaitView(null, true, CairnIcons.Hourglass, "Attente annulée", "")
            paused ->
                WaitView(
                    null,
                    true,
                    CairnIcons.Pause,
                    waitTarget(latest ?: wakeup!!, now).title,
                    "",
                )
            resume != null ->
                WaitView(
                    if (resume.canResume) WaitTone.WARNING else null,
                    false,
                    if (resume.canResume) CairnIcons.Alert
                    else waitIcon(waitTarget(latest ?: wakeup!!, now).kind),
                    resume.title,
                    listOf(waitTarget(latest ?: wakeup!!, now).short, resume.detail)
                        .filter { it.isNotBlank() }
                        .joinToString(" · "),
                )
            // A run's history cannot tell whether the wait still stands: it is shown as recorded.
            else -> {
                val target = waitTarget(latest ?: wakeup!!, now)
                WaitView(
                    if (live != null) null else WaitTone.NEUTRAL,
                    false,
                    waitIcon(target.kind),
                    if (live != null) target.title else recordedTitle(wakeup!!, now),
                    "",
                )
            }
        }
    val (container, content) =
        when {
            view.paused || view.tone == WaitTone.NEUTRAL ->
                MaterialTheme.colorScheme.surfaceContainerHigh to
                    MaterialTheme.colorScheme.onSurfaceVariant
            view.tone == WaitTone.OK -> signal.success.copy(alpha = 0.14f) to signal.success
            view.tone == WaitTone.ERROR ->
                MaterialTheme.colorScheme.errorContainer to MaterialTheme.colorScheme.error
            view.tone == WaitTone.WARNING -> signal.warningSoft to signal.warning
            else ->
                MaterialTheme.colorScheme.primaryContainer to
                    MaterialTheme.colorScheme.onPrimaryContainer
        }
    Surface(
        modifier = Modifier.fillMaxWidth().testTag("chat-wait"),
        color = MaterialTheme.colorScheme.surface,
        shape = RoundedCornerShape(14.dp),
        border =
            androidx.compose.foundation.BorderStroke(
                1.dp,
                MaterialTheme.colorScheme.outlineVariant,
            ),
    ) {
        Column {
            if (compact && latest != null) {
                WaitSummary(
                    latest,
                    members,
                    groupMode,
                    links,
                    now,
                    expanded,
                    { expanded = !expanded },
                    live?.takeIf { pausable },
                )
            } else
                Row(Modifier.padding(12.dp), verticalAlignment = Alignment.Top) {
                    Box {
                        Box(
                            Modifier.size(34.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(container),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(view.icon, null, Modifier.size(18.dp), tint = content)
                        }
                        if (pending)
                            Box(
                                Modifier.align(Alignment.TopEnd)
                                    .offset(2.dp, (-2).dp)
                                    .size(9.dp)
                                    .clip(CircleShape)
                                    .background(MaterialTheme.colorScheme.primary)
                            )
                    }
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(view.title, style = MaterialTheme.typography.titleSmall)
                        if (reason.isNotBlank()) WaitReason(reason)
                        if (view.detail.isNotBlank())
                            Text(
                                view.detail,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        if (receipt.isNotBlank()) JobDetails(receipt)
                        val chips =
                            if (!finished && !cancelled && !state.replaced && wakeup != null)
                                waitTarget(latest ?: wakeup, now).details
                            else emptyList()
                        val retrying = pending && !latest?.lastError.isNullOrBlank()
                        // Plugin conditions are polled: say when Cairn looks again.
                        // Cairn checks them only once the turn has ended, and until the deadline.
                        val polled =
                            pending &&
                                live?.settled == true &&
                                latest != null &&
                                !waitDue(latest, now) &&
                                !retrying &&
                                wakeup?.condition != null &&
                                // A group times each of its conditions in its own list.
                                wakeup.conditionJson.string("type") != "group"
                        val next = latest?.nextCheckAt
                        val checked =
                            if (!polled) ""
                            else if (next != null && next > now)
                                "Contrôle dans ${timeLeft(next - now)}"
                            else "Contrôle en cours…"
                        if (chips.isNotEmpty() || retrying || checked.isNotEmpty())
                            FlowRow(
                                Modifier.padding(top = 6.dp),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                chips.forEach { WaitChip(it) }
                                if (checked.isNotEmpty())
                                    WaitChip(
                                        checked,
                                        MaterialTheme.colorScheme.primaryContainer,
                                        MaterialTheme.colorScheme.onPrimaryContainer,
                                    )
                                if (retrying)
                                    WaitChip(
                                        "Contrôle échoué · nouvel essai",
                                        signal.warningSoft,
                                        signal.warning,
                                    )
                            }
                    }
                    if (pending && wakeup != null && resume == null) {
                        Spacer(Modifier.width(10.dp))
                        Column(horizontalAlignment = Alignment.End) {
                            Text(
                                waitCountdown(wakeup, now),
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Bold,
                                color = MaterialTheme.colorScheme.primary,
                            )
                            // A timer names its time in the title already.
                            if (wakeup.condition != null)
                                Text(
                                    "échéance ${wakeTime(wakeup.wakeAt, now)}",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                        }
                    } else if (paused && !finished && wakeup != null) {
                        Spacer(Modifier.width(10.dp))
                        Column(horizontalAlignment = Alignment.End) {
                            Text(
                                "En pause",
                                style = MaterialTheme.typography.titleSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            if (wakeup.condition != null)
                                Text(
                                    "échéance ${wakeTime(wakeup.wakeAt, now)}",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                        }
                    } else if (!finished && live == null && wakeup?.condition != null) {
                        Spacer(Modifier.width(10.dp))
                        Text(
                            "Échéance ${wakeTime(wakeup.wakeAt, now)}",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            if (!compact) WaitLinks(links)
            if (groupMode != null && members.isNotEmpty() && (!compact || expanded))
                WaitMembers(
                    members,
                    groupMode,
                    live = pending,
                    finished = finished,
                    timedOut = observation.string("state") == "timed_out",
                    folded = finished && !current,
                    now = now,
                    openChat = live?.openChat,
                    inlineList = compact,
                    modifier = Modifier.padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
                )
            if (compact && expanded && latest != null) {
                Column(Modifier.padding(horizontal = 14.dp).padding(bottom = 12.dp)) {
                    if (groupMode != null)
                        Text(
                            if (groupMode == "any") "Reprise au premier résultat"
                            else "Reprise après tous les résultats",
                            style = MaterialTheme.typography.labelMedium,
                        )
                    if (reason.isNotBlank()) WaitReason(reason)
                    val details = waitTarget(latest, now).details
                    if (details.isNotEmpty())
                        Text(
                            details.joinToString(" · "),
                            style = MaterialTheme.typography.bodySmall,
                        )
                    latest.nextCheckAt
                        ?.takeIf { it > now && !waitDue(latest, now) }
                        ?.let {
                            Text(
                                "Contrôle dans ${timeLeft(it - now)}",
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                }
            }
            val resumeWait = live?.resumeWait
            if (resume?.canResume == true && live != null && wakeup != null && resumeWait != null)
                Button(
                    onClick = { resumeWait(wakeup.id) },
                    enabled = !live.busy,
                    modifier =
                        Modifier.align(Alignment.End)
                            .padding(end = 12.dp, bottom = 8.dp)
                            .testTag("chat-wait-resume"),
                ) {
                    Icon(CairnIcons.Retry, null, Modifier.size(14.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("L’arrêter et reprendre")
                }
            if (!compact && pausable && live != null)
                TextButton(
                    onClick = live.pause,
                    enabled = !live.busy,
                    modifier = Modifier.align(Alignment.End).padding(end = 4.dp),
                ) {
                    Icon(CairnIcons.Pause, null, Modifier.size(14.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("Mettre en pause")
                }
            if (!compact && pending && wakeup != null) {
                val total = (wakeup.wakeAt - wakeup.createdAt).coerceAtLeast(1)
                LinearProgressIndicator(
                    progress = { ((now - wakeup.createdAt).toFloat() / total).coerceIn(0f, 1f) },
                    modifier = Modifier.fillMaxWidth().height(3.dp),
                    drawStopIndicator = {},
                    gapSize = 0.dp,
                )
            }
        }
    }
}

@Composable
private fun WaitChip(
    text: String,
    container: Color = MaterialTheme.colorScheme.surfaceContainerHigh,
    content: Color = MaterialTheme.colorScheme.onSurfaceVariant,
) {
    Text(
        text,
        Modifier.clip(CircleShape)
            .background(container)
            .padding(horizontal = 8.dp, vertical = 2.dp),
        style = MaterialTheme.typography.labelSmall,
        color = content,
        maxLines = 1,
    )
}

/** Why the agent waits: a long reason is clamped so the card stays small, and can be expanded. */
@Composable
private fun WaitReason(reason: String) {
    var expanded by rememberSaveable(reason) { mutableStateOf(false) }
    var clamped by remember(reason) { mutableStateOf(false) }
    Text(
        reason,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = if (expanded) Int.MAX_VALUE else 3,
        overflow = TextOverflow.Ellipsis,
        onTextLayout = { if (!expanded) clamped = it.hasVisualOverflow },
    )
    if (clamped || expanded)
        Text(
            if (expanded) "Voir moins" else "Voir plus",
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.primary,
            modifier =
                Modifier.clickable(role = Role.Button) { expanded = !expanded }
                    .padding(vertical = 4.dp),
        )
}

/**
 * The conditions of a grouped wait, each with its own result as it arrives. A segmented meter sums
 * them up; the list stays open until the conversation moves past the wait.
 */
@Composable
private fun WaitMembers(
    members: List<WaitMember>,
    mode: String,
    live: Boolean,
    finished: Boolean,
    timedOut: Boolean,
    folded: Boolean,
    inlineList: Boolean,
    now: Long,
    openChat: ((String) -> Unit)?,
    modifier: Modifier = Modifier,
) {
    var open by rememberSaveable(folded) { mutableStateOf(!folded) }
    val received = remember(members) { members.count { it.outcome != null } }
    val pageSize = 10
    var selectedPage by rememberSaveable { mutableIntStateOf(0) }
    val pageCount = (members.size - 1) / pageSize + 1
    val page = selectedPage.coerceIn(0, pageCount - 1)
    val start = page * pageSize
    val visible = members.subList(start, minOf(start + pageSize, members.size))
    // Small groups retain individual segments; large groups aggregate by outcome.
    val segments =
        remember(members) {
            if (members.size <= pageSize) members.map { it.outcome?.tone to 1 }
            else members.groupingBy { it.outcome?.tone }.eachCount().map { it.key to it.value }
        }
    // With `any`, the first result in the agent's order is the one that resumed the conversation.
    val first =
        remember(members, mode, finished) {
            if (mode == "any" && finished) members.indexOfFirst { it.outcome != null } else -1
        }
    val pulse by
        rememberInfiniteTransition(label = "wait-members")
            .animateFloat(
                0.25f,
                0.7f,
                infiniteRepeatable(tween(1200), RepeatMode.Reverse),
                label = "pending",
            )
    Column(modifier.testTag("wait-members")) {
        if (!inlineList)
            Row(
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .clickable(
                        role = Role.Button,
                        onClickLabel =
                            if (open) "Masquer les conditions" else "Afficher les conditions",
                    ) {
                        open = !open
                    }
                    .padding(vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (mode == "any") WaitChip("Un seul", signal.attentionSoft, signal.attention)
                else
                    WaitChip(
                        "Tous",
                        MaterialTheme.colorScheme.primaryContainer,
                        MaterialTheme.colorScheme.onPrimaryContainer,
                    )
                Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    segments.forEachIndexed { index, (tone, count) ->
                        val color =
                            when (tone) {
                                WaitTone.OK -> signal.success
                                WaitTone.ERROR -> MaterialTheme.colorScheme.error
                                WaitTone.WARNING -> signal.warning
                                WaitTone.NEUTRAL -> MaterialTheme.colorScheme.outline
                                null ->
                                    if (live) MaterialTheme.colorScheme.primary.copy(alpha = pulse)
                                    else MaterialTheme.colorScheme.surfaceContainerHighest
                            }
                        Box(
                            Modifier.weight(count.toFloat())
                                .height(6.dp)
                                .clip(CircleShape)
                                .background(color)
                                .then(
                                    if (members.size <= pageSize && index == first)
                                        Modifier.border(1.dp, signal.attention, CircleShape)
                                    else Modifier
                                )
                        )
                    }
                }
                Text(
                    "$received/${members.size}",
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Icon(
                    CairnIcons.Down,
                    null,
                    Modifier.size(16.dp).rotate(if (open) 180f else 0f),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        AnimatedVisibility(inlineList || open) {
            Surface(
                Modifier.fillMaxWidth().padding(top = 4.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow,
                shape = RoundedCornerShape(12.dp),
                border =
                    androidx.compose.foundation.BorderStroke(
                        1.dp,
                        MaterialTheme.colorScheme.outlineVariant,
                    ),
            ) {
                Column {
                    visible.forEachIndexed { index, member ->
                        if (index > 0)
                            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        WaitMemberRow(
                            member,
                            live,
                            finished,
                            timedOut,
                            start + index == first,
                            now,
                            openChat,
                        )
                    }
                    if (pageCount > 1) {
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        Row(
                            Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            TextButton(onClick = { selectedPage = page - 1 }, enabled = page > 0) {
                                Text("Précédent")
                            }
                            Text(
                                "${start + 1}–${minOf(start + pageSize, members.size)} sur ${members.size}",
                                style = MaterialTheme.typography.labelSmall,
                            )
                            TextButton(
                                onClick = { selectedPage = page + 1 },
                                enabled = page + 1 < pageCount,
                            ) {
                                Text("Suivant")
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun WaitMemberRow(
    member: WaitMember,
    live: Boolean,
    finished: Boolean,
    timedOut: Boolean,
    first: Boolean,
    now: Long,
    openChat: ((String) -> Unit)?,
) {
    val outcome = member.outcome
    val status =
        when {
            member.jobStatus != null && (live || outcome != null) -> member.jobStatus
            outcome != null ->
                listOf(outcome.title, outcome.detail).filter { it.isNotBlank() }.joinToString(" · ")
            finished ->
                if (timedOut) "Aucun résultat avant l’échéance"
                else "Inutile : un autre résultat est arrivé avant"
            !live -> "Résultat attendu"
            member.lastError != null -> "Contrôle échoué · nouvel essai"
            member.kind == WaitKind.TASK -> "Attente de sa fin"
            member.nextCheckAt != null ->
                if (member.nextCheckAt > now) "Contrôle dans ${timeLeft(member.nextCheckAt - now)}"
                else "Contrôle en cours…"
            else -> "Résultat attendu"
        }
    val tint =
        when {
            outcome?.tone == WaitTone.OK -> signal.success
            outcome?.tone == WaitTone.ERROR -> MaterialTheme.colorScheme.error
            outcome?.tone == WaitTone.WARNING -> signal.warning
            live && member.lastError != null -> signal.warning
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        }
    val openTarget = member.chatId?.let { target -> openChat?.let { { it(target) } } }
    val openLabel = "Ouvrir la tâche"
    Row(
        Modifier.fillMaxWidth()
            .testTag("wait-member")
            .then(
                if (openTarget != null)
                    Modifier.clickable(
                        role = Role.Button,
                        onClickLabel = openLabel,
                        onClick = openTarget,
                    )
                else Modifier
            )
            .alpha(if (finished && outcome == null) 0.6f else 1f)
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
            when {
                outcome == null && live ->
                    CircularProgressIndicator(
                        Modifier.size(18.dp),
                        strokeWidth = 2.dp,
                        trackColor = MaterialTheme.colorScheme.outlineVariant,
                    )
                outcome == null ->
                    Box(
                        Modifier.size(18.dp)
                            .border(1.dp, MaterialTheme.colorScheme.outline, CircleShape)
                    )
                else -> {
                    val (container, content, icon) =
                        when (outcome.tone) {
                            WaitTone.OK ->
                                Triple(
                                    signal.success,
                                    MaterialTheme.colorScheme.surface,
                                    CairnIcons.Check,
                                )
                            WaitTone.ERROR ->
                                Triple(
                                    MaterialTheme.colorScheme.error,
                                    MaterialTheme.colorScheme.onError,
                                    CairnIcons.Close,
                                )
                            WaitTone.WARNING ->
                                Triple(signal.warningSoft, signal.warning, CairnIcons.Alert)
                            WaitTone.NEUTRAL ->
                                Triple(
                                    MaterialTheme.colorScheme.surfaceContainerHighest,
                                    MaterialTheme.colorScheme.onSurfaceVariant,
                                    CairnIcons.Check,
                                )
                        }
                    Box(
                        Modifier.size(22.dp).clip(CircleShape).background(container),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(icon, null, Modifier.size(13.dp), tint = content)
                    }
                }
            }
        }
        Column(Modifier.weight(1f)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    member.title,
                    Modifier.weight(1f, fill = false),
                    style = MaterialTheme.typography.labelLarge,
                )
                if (member.links.isEmpty()) member.details.take(2).forEach { WaitChip(it) }
                if (first) WaitChip("Premier", signal.attentionSoft, signal.attention)
            }
            if (member.links.isNotEmpty())
                Text(
                    member.details.joinToString(" · "),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            Text(
                status,
                style = MaterialTheme.typography.bodySmall,
                color = tint,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (member.jobStatus != null && outcome != null && outcome.detail.isNotBlank())
                JobDetails(outcome.detail)
            WaitLinks(member.links)
        }
        if (openTarget != null)
            Icon(
                CairnIcons.Right,
                null,
                Modifier.size(16.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
    }
}
