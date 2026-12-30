package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.Chat
import build.cairn.app.data.ChatWakeup
import build.cairn.contracts.ChatGoal

/** The longest objective the server accepts. */
internal const val GOAL_CHARS = 4000

internal sealed interface GoalCommand {
    data class Set(val objective: String) : GoalCommand

    data class Update(val action: String) : GoalCommand
}

private val goalPrefix = Regex("^/goal(?:\\s|$)", RegexOption.IGNORE_CASE)

/** Reads `/goal <objective>` or `/goal pause|resume|clear`; any other text is ordinary. */
internal fun goalCommand(text: String): GoalCommand? {
    val command = text.trim()
    if (!goalPrefix.containsMatchIn(command)) return null
    val objective = command.drop("/goal".length).trim()
    val action = objective.lowercase()
    return if (action in setOf("pause", "resume", "clear")) GoalCommand.Update(action)
    else GoalCommand.Set(objective)
}

/** What a returned message said when it was sent: one that set the goal gets its command back. */
internal fun commandText(text: String, goal: ChatGoal?): String {
    val written = text.trim()
    return if (written.isNotEmpty() && written == goal?.objective?.trim()) "/goal $written"
    else written
}

/** Why a goal command cannot be sent as it is. */
internal fun goalProblem(command: GoalCommand, hasGoal: Boolean, plan: Boolean): String? =
    when (command) {
        is GoalCommand.Update ->
            if (hasGoal) null
            else
                "Cette conversation n’a pas d’objectif. Écrivez /goal suivi du résultat à atteindre."
        is GoalCommand.Set ->
            when {
                command.objective.isEmpty() -> "Décrivez le résultat à atteindre après /goal."
                command.objective.codePointCount(0, command.objective.length) > GOAL_CHARS ->
                    "Décrivez l’objectif en $GOAL_CHARS caractères au plus."
                plan -> "Désactivez Plan pour définir un objectif."
                else -> null
            }
    }

private val goalStart = Regex("^/g(?:o(?:a(?:l(?:\\s[\\s\\S]*)?)?)?)?$", RegexOption.IGNORE_CASE)

/** What `/goal` does, while it is being written. */
internal fun goalHint(draft: String, hasGoal: Boolean, comparisonTrial: Boolean = false): String? =
    when {
        !goalStart.matches(draft.trimStart()) -> null
        comparisonTrial -> "Choisissez cette solution dans la comparaison avant d’utiliser /goal."
        hasGoal ->
            "/goal remplace l’objectif actuel. Aussi : /goal pause, /goal resume et /goal clear."
        else ->
            "/goal suivi du résultat à atteindre : Cairn enchaîne les tours jusqu’à ce que l’agent l’ait vérifié."
    }

/** Cairn starts the goal's next turn through a wakeup due at once: nobody waits for it. */
internal fun continuesGoal(wakeup: ChatWakeup?) = wakeup?.id?.startsWith("goal:") == true

internal const val GOAL_CONTINUES = "Poursuite de l’objectif"

internal enum class GoalTone {
    ACTIVE,
    HELD,
    ATTENTION,
    DONE,
}

/** [action] is what a person can do besides clearing the goal. */
internal data class GoalState(val label: String, val tone: GoalTone, val action: String?)

internal fun goalState(chat: Chat): GoalState? {
    val goal = chat.goal ?: return null
    // A stop, a failure, a plan turn or a paused queue holds an active goal until someone
    // resumes it.
    // A turn moving to another coding agent stops on the way: it goes on by itself.
    val stopped =
        chat.codingAgentSwitch == null &&
            chat.execution?.status in setOf("failed", "interrupted", "cancelled")
    val turn = chat.execution?.chatExecution
    val planned =
        chat.execution?.status == "succeeded" &&
            (turn?.plan == true || (turn?.operation == "compact" && turn.afterPlan == true))
    return when {
        goal.status == "completed" -> GoalState("Objectif atteint", GoalTone.DONE, null)
        goal.status == "blocked" -> GoalState("Objectif bloqué", GoalTone.ATTENTION, "resume")
        goal.status == "limited" ->
            GoalState("Limite de tours atteinte", GoalTone.ATTENTION, "resume")
        goal.status == "paused" || chat.paused || stopped || planned ->
            GoalState("Objectif en pause", GoalTone.HELD, "resume")
        else -> GoalState("Objectif", GoalTone.ACTIVE, "pause")
    }
}

/** What Cairn keeps working toward, beside the composer. Tapping it shows the whole objective. */
@Composable
internal fun GoalBar(
    goal: ChatGoal,
    state: GoalState,
    busy: Boolean,
    canResume: Boolean,
    update: (String) -> Unit,
) {
    var open by rememberSaveable { mutableStateOf(false) }
    val color =
        when (state.tone) {
            GoalTone.ACTIVE -> MaterialTheme.colorScheme.primary
            GoalTone.HELD -> MaterialTheme.colorScheme.onSurfaceVariant
            GoalTone.ATTENTION -> MaterialTheme.colorScheme.error
            GoalTone.DONE -> MaterialTheme.colorScheme.tertiary
        }
    Surface(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp).padding(top = 4.dp).testTag("goal-bar"),
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Column {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Row(
                    Modifier.weight(1f)
                        .clickable(
                            onClickLabel = if (open) "Réduire l’objectif" else "Afficher l’objectif"
                        ) {
                            open = !open
                        }
                        .heightIn(min = 48.dp)
                        .padding(start = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(CairnIcons.Target, null, Modifier.size(16.dp), tint = color)
                    Text(
                        state.label,
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = color,
                        maxLines = 1,
                    )
                    Text(
                        goal.objective,
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.labelMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Icon(
                        CairnIcons.Down,
                        null,
                        Modifier.size(16.dp).rotate(if (open) 180f else 0f),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                val action = state.action
                if (action == "pause" || (action == "resume" && canResume))
                    IconButton(onClick = { update(action) }, enabled = !busy) {
                        Icon(
                            if (action == "pause") CairnIcons.Pause else CairnIcons.Play,
                            if (action == "pause") "Mettre l’objectif en pause"
                            else "Reprendre l’objectif",
                            Modifier.size(18.dp),
                        )
                    }
                IconButton(onClick = { update("clear") }, enabled = !busy) {
                    Icon(CairnIcons.Close, "Retirer l’objectif", Modifier.size(18.dp))
                }
            }
            if (open)
                Column(
                    Modifier.heightIn(max = 240.dp)
                        .verticalScroll(rememberScrollState())
                        .padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(goal.objective, style = MaterialTheme.typography.bodySmall)
                    goal.note
                        ?.takeIf { it.isNotBlank() }
                        ?.let {
                            Text(
                                it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    Text(
                        "${goal.turns} tours automatiques sur ${goal.maxTurns}",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
        }
    }
}
