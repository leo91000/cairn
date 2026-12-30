package build.cairn.app.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.serialization.json.*

internal data class WaitLink(val label: String, val url: String, val repository: String)

private val repositoryName = Regex("[a-zA-Z0-9_.-]{1,100}/[a-zA-Z0-9_.-]{1,100}")

internal fun validGithubRepository(value: String) =
    repositoryName.matches(value) && value.split('/').none { it == "." || it == ".." }

/** Construct only github.com destinations from the authorized display or result. */
internal fun githubWaitLinks(
    condition: JsonObject?,
    details: List<String>,
    result: JsonObject?,
): List<WaitLink> {
    val source = condition ?: result
    if (source.string("pluginId") != "github" || result.string("state") == "unavailable")
        return emptyList()
    val workflow = source.string("type") == "github_workflow"
    val follow = source.string("type") == "github_follow"
    if (!workflow && !follow && source.string("type") != "github_pr_checks") return emptyList()
    val repo = result.string("repository").ifBlank { details.firstOrNull { '/' in it }.orEmpty() }
    if (!validGithubRepository(repo)) return emptyList()

    val base = "https://github.com/$repo"
    fun number(data: JsonObject?, key: String) =
        (data?.get(key) as? JsonPrimitive)?.takeUnless { it.isString }?.longOrNull
    if (follow) {
        val n = number(source, "number")?.takeIf { it in 1..Int.MAX_VALUE } ?: return emptyList()
        return when (source.string("kind")) {
            "pull" -> listOf(WaitLink("PR #$n", "$base/pull/$n", repo))
            "issue" -> listOf(WaitLink("Ticket #$n", "$base/issues/$n", repo))
            else -> emptyList()
        }
    }
    val pr =
        if (workflow)
            if (result.string("type") == "github_workflow") number(result, "prNumber")
            else details.firstOrNull { it.startsWith("PR #") }?.drop(4)?.toLongOrNull()
        else number(source, "prNumber")
    val run = number(source, "runId")
    return buildList {
        if (pr != null && pr in 1..9007199254740991L)
            add(WaitLink("PR #$pr", "$base/pull/$pr", repo))
        if (workflow && run != null && run in 1..9007199254740991L)
            add(WaitLink("Actions #$run", "$base/actions/runs/$run", repo))
    }
}

internal fun jobStatus(result: JsonObject?, outcome: WaitOutcome?): String {
    if (outcome == null) return "En cours"
    if (outcome.tone != WaitTone.OK) return outcome.title
    val receipt = result?.get("jobResult").asObject()?.get("receipt").asObject()
    val ms = (receipt?.get("elapsedMs") as? JsonPrimitive)?.longOrNull ?: return "Réussi"
    val seconds = Math.round(ms / 1000.0)
    return when {
        seconds < 1 -> "< 1 s"
        seconds < 60 -> "$seconds s"
        else -> "${seconds / 60} min ${seconds % 60} s"
    }
}

@Composable
internal fun WaitLinks(links: List<WaitLink>) {
    if (links.isEmpty()) return
    val handler = LocalUriHandler.current
    var failed by remember(links) { mutableStateOf(false) }
    FlowRow {
        links.forEach { link ->
            TextButton(onClick = { failed = runCatching { handler.openUri(link.url) }.isFailure }) {
                Text(link.label)
                Spacer(Modifier.width(4.dp))
                Icon(CairnIcons.External, null, Modifier.size(14.dp))
            }
        }
    }
    if (failed) Text("Impossible d’ouvrir GitHub", color = MaterialTheme.colorScheme.error)
}

@Composable
internal fun JobDetails(detail: String) {
    var open by remember(detail) { mutableStateOf(false) }
    TextButton(onClick = { open = !open }) { Text(if (open) "Masquer les détails" else "Détails") }
    if (open) Text(detail, style = MaterialTheme.typography.bodySmall)
}

@Composable
internal fun WaitSummary(
    wakeup: ChatWakeup,
    members: List<WaitMember>,
    mode: String?,
    links: List<WaitLink>,
    now: Long,
    expanded: Boolean,
    toggle: () -> Unit,
    pause: LiveWait?,
) {
    val remaining = members.filter { it.outcome == null }
    val retrying = remaining.firstOrNull { it.lastError != null }
    val problem =
        members.firstOrNull { it.outcome?.tone == WaitTone.ERROR }
            ?: members.firstOrNull { it.outcome?.tone == WaitTone.WARNING }
            ?: retrying
    val focused =
        problem
            ?: remaining.singleOrNull()
            ?: if (mode == "any")
                remaining.firstOrNull { it.jobStatus != null || it.links.isNotEmpty() }
            else null
    val title =
        when {
            focused != null -> focused.title
            mode == "any" -> "Premier résultat"
            members.isNotEmpty() -> "${remaining.size} résultats attendus"
            wakeup.conditionJson.string("type") == "job_finished" -> waitTarget(wakeup, now).short
            wakeup.conditionJson.string("type") == "github_pr_checks" -> "Vérifications requises"
            wakeup.conditionJson.string("type") == "github_follow" -> "Suivi GitHub"
            else -> "GitHub Actions"
        }
    val due = waitDue(wakeup, now)
    val retry = retrying != null || !wakeup.lastError.isNullOrBlank()
    val retryLabel = if (due) "Contrôle échoué" else "Contrôle échoué · nouvel essai"
    val issue =
        listOfNotNull(problem?.outcome?.title, retryLabel.takeIf { retry }).joinToString(" · ")
    val status = issue.ifBlank { if (mode == "any") "Au premier résultat" else "En cours" }
    Row(
        Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            Modifier.weight(1f)
                .testTag("wait-summary")
                .clickable(
                    role = Role.Button,
                    onClickLabel =
                        if (expanded) "Masquer les conditions" else "Afficher les conditions",
                    onClick = toggle,
                )
                .padding(vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (members.isNotEmpty()) {
                val count = members.size - remaining.size
                // The ring sweeps to its new share as each result arrives; one shown at rest
                // does not.
                val share by
                    animateFloatAsState(
                        count.toFloat() / members.size,
                        stateSpec(settleSpec()),
                        label = "wait ring",
                    )
                Box(contentAlignment = Alignment.Center) {
                    if (members.size < 100)
                        CircularProgressIndicator(
                            progress = { share },
                            modifier = Modifier.size(44.dp).testTag("wait-ring"),
                            strokeWidth = 3.dp,
                            gapSize = 0.dp,
                            trackColor = MaterialTheme.colorScheme.outlineVariant,
                        )
                    Text("$count/${members.size}", style = MaterialTheme.typography.labelMedium)
                }
            } else
                Icon(
                    CairnIcons.Layers,
                    null,
                    Modifier.size(22.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
            Column(Modifier.weight(1f)) {
                Text(
                    title,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = if (expanded) Int.MAX_VALUE else 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    if (due)
                        listOf(issue, "Reprise imminente")
                            .filter { it.isNotBlank() }
                            .joinToString(" · ")
                    else "$status · limite à ${wakeTime(wakeup.wakeAt, now)}",
                    style = MaterialTheme.typography.bodySmall,
                    color =
                        if (problem != null || retry) MaterialTheme.colorScheme.error
                        else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Icon(CairnIcons.Down, null, Modifier.size(16.dp).rotate(if (expanded) 180f else 0f))
        }
        if (pause != null)
            FilledTonalIconButton(onClick = pause.pause, enabled = !pause.busy) {
                Icon(CairnIcons.Pause, "Mettre en pause", Modifier.size(18.dp))
            }
    }
    if (members.isEmpty()) WaitLinks(links)
    else if (!expanded) {
        val target = focused ?: remaining.firstOrNull { it.links.isNotEmpty() }
        WaitLinks(target?.links.orEmpty())
    }
}
