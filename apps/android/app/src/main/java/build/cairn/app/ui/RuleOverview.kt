package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleRun
import build.cairn.contracts.ListHookRuleRunsOutput
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import kotlinx.coroutines.CancellationException
import kotlinx.serialization.json.JsonObject

private const val FIRST_STEPS = 40
private const val HISTORY_DAYS = 30

private val flowIcons =
    mapOf(
        FlowKind.Condition to CairnIcons.Branch,
        FlowKind.Each to CairnIcons.Retry,
        FlowKind.Agent to CairnIcons.Chat,
        FlowKind.Tool to CairnIcons.Plug,
        FlowKind.Conversation to CairnIcons.Chat,
        FlowKind.Value to CairnIcons.Book,
        FlowKind.Wait to CairnIcons.Hourglass,
        FlowKind.Code to CairnIcons.Code,
    )

/** What follows the trigger, step by step, for someone who will not read the code. */
@Composable
internal fun RuleFlow(
    definition: JsonObject,
    catalog: HookRuleCatalog?,
    agentName: (String) -> String,
) {
    val steps =
        remember(definition, catalog, agentName) {
            flowSteps(definition, FlowNames(agentName, catalog))
        }
    if (steps.isEmpty()) return
    var all by rememberSaveable { mutableStateOf(false) }
    SignalSection("Ce qui se passe")
    Column(Modifier.testTag("rule-flow"), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        for (step in if (all) steps else steps.take(FIRST_STEPS)) FlowCard(step, agentName)
        if (!all && steps.size > FIRST_STEPS)
            TextButton(onClick = { all = true }) {
                Text("Afficher les ${steps.size - FIRST_STEPS} étapes suivantes")
            }
    }
}

@Composable
private fun FlowCard(step: FlowStep, agentName: (String) -> String) {
    val inset = (minOf(step.depth, 3) * 16 + maxOf(0, step.depth - 3) * 4).coerceAtMost(96).dp
    Column(
        Modifier.padding(start = inset).semantics(mergeDescendants = true) {},
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        step.branch?.let { Note(it, Modifier.padding(start = 14.dp, top = 2.dp)) }
        Surface(
            shape = RoundedCornerShape(18.dp),
            color = MaterialTheme.colorScheme.surface,
            border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        ) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (step.agentId != null) AgentAvatar(agentName(step.agentId), step.agentId, 40.dp)
                else RowMark(flowIcons.getValue(step.kind))
                Column(Modifier.weight(1f)) {
                    Note(step.label)
                    Text(
                        step.title,
                        style = MaterialTheme.typography.bodyLarge,
                        fontWeight = FontWeight.SemiBold,
                    )
                    step.detail?.let {
                        Text(
                            it,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 3,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

internal data class RuleDay(val date: LocalDate, val total: Int, val failed: Int)

/** The runs of the last days, today included, one count per local day. Skips are not runs. */
internal fun ruleDays(
    runs: List<HookRuleRun>,
    today: LocalDate,
    zone: ZoneId,
    count: Int = HISTORY_DAYS,
): List<RuleDay> {
    val byDay =
        runs
            .filterNot { it.skipped }
            .groupBy { Instant.ofEpochMilli(it.createdAt).atZone(zone).toLocalDate() }
    return List(count) { index ->
        val date = today.minusDays((count - 1L) - index)
        val own = byDay[date].orEmpty()
        RuleDay(date, own.size, own.count { it.status == "failed" })
    }
}

internal fun ruleRunsSummary(runs: List<HookRuleRun>): String {
    val launched = runs.filterNot { it.skipped }
    val failed = launched.count { it.status == "failed" }
    val skipped = runs.size - launched.size
    val times = launched.mapNotNull { run ->
        run.finishedAt?.takeIf { run.status == "completed" }?.minus(run.createdAt)
    }
    return listOfNotNull(
            when (launched.size) {
                0 -> "Aucune exécution"
                1 -> "1 exécution"
                else -> "${launched.size} exécutions"
            },
            "$failed en échec".takeIf { failed > 0 },
            times
                .takeIf { it.isNotEmpty() }
                ?.let { "${duration(it.average().toLong())} en moyenne" },
            when (skipped) {
                0 -> null
                1 -> "1 lancement ignoré"
                else -> "$skipped lancements ignorés"
            },
        )
        .joinToString(" · ")
}

/** The last 30 days of a rule, one bar per day. */
@Composable
internal fun RuleLately(vm: CairnViewModel, ruleId: String) {
    val zone = ZoneId.systemDefault()
    var output by remember(ruleId) { mutableStateOf<ListHookRuleRunsOutput?>(null) }
    var today by remember { mutableStateOf(LocalDate.now(zone)) }
    var error by remember(ruleId) { mutableStateOf("") }
    var unknown by remember(ruleId) { mutableStateOf(false) }
    var attempt by remember(ruleId) { mutableIntStateOf(0) }
    Poll("rule-runs:${vm.api.cacheScope}:$ruleId:$attempt", 10000) {
        if (unknown) return@Poll
        val day = LocalDate.now(zone)
        val from = day.minusDays(HISTORY_DAYS - 1L).atStartOfDay(zone).toInstant().toEpochMilli()
        val to = day.plusDays(1).atStartOfDay(zone).toInstant().toEpochMilli()
        try {
            output = vm.api.get("/hook-rules/runs?from=$from&to=$to&ruleId=${segment(ruleId)}")
            today = day
            error = ""
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // An installation that was not updated yet reads this path as a rule named "runs".
            if (e is ApiException && e.status in setOf(400, 404)) unknown = true
            else error = e.message.orEmpty().ifBlank { "Le chargement a échoué." }
        }
    }
    if (unknown) return
    SignalSection(
        "$HISTORY_DAYS derniers jours",
        help =
            listOfNotNull(
                    "Un lancement est ignoré tant qu’une conversation de la règle travaille encore."
                        .takeIf { output?.runs.orEmpty().any { it.skipped == true } },
                    "Certaines exécutions peuvent manquer : Cairn garde les 200 dernières de chaque règle."
                        .takeIf { output?.runsTruncated.orEmpty().isNotEmpty() },
                )
                .joinToString("\n\n")
                .takeIf { it.isNotEmpty() },
    )
    if (error.isNotEmpty())
        Column {
            Text(
                "Les exécutions n’ont pas pu être chargées. $error",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
            TextButton(onClick = { attempt++ }) { Text("Réessayer") }
        }
    val loaded = output
    if (loaded == null) {
        if (error.isEmpty()) Note("Chargement des exécutions…")
        return
    }
    val days = remember(loaded, today, zone) { ruleDays(loaded.runs, today, zone) }
    val summary = remember(loaded) { ruleRunsSummary(loaded.runs) }
    RuleBars(days, "$summary, sur les $HISTORY_DAYS derniers jours")
    Text(summary, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
    if (loaded.runsTruncated.isNotEmpty()) Note("Certaines peuvent manquer.")
}

@Composable
private fun RuleBars(days: List<RuleDay>, description: String) {
    val most = maxOf(1, days.maxOf { it.total })
    val colors = MaterialTheme.colorScheme
    Row(
        Modifier.fillMaxWidth().height(64.dp).clearAndSetSemantics {
            contentDescription = description
        },
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        for (day in days) {
            val bar = Modifier.weight(1f).clip(RoundedCornerShape(3.dp))
            if (day.total == 0) {
                Box(bar.height(3.dp).background(colors.surfaceContainerHighest))
                continue
            }
            Column(bar.fillMaxHeight(maxOf(0.1f, day.total / most.toFloat()))) {
                if (day.failed > 0)
                    Box(
                        Modifier.fillMaxWidth()
                            .weight(day.failed.toFloat())
                            .background(colors.error)
                    )
                if (day.total > day.failed)
                    Box(
                        Modifier.fillMaxWidth()
                            .weight((day.total - day.failed).toFloat())
                            .background(colors.primary)
                    )
            }
        }
    }
}
