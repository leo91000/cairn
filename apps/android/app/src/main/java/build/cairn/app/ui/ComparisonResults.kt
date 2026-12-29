package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.ChatInput
import build.cairn.contracts.ComparisonResult
import build.cairn.contracts.ModelComparison
import build.cairn.contracts.UpdateModelComparisonInput
import build.cairn.contracts.getModelComparison
import build.cairn.contracts.updateModelComparison
import kotlinx.coroutines.CancellationException

internal fun comparisonState(state: String) =
    when (state) {
        "queued" -> "En file"
        "paused" -> "En pause"
        "running" -> "En cours"
        "waiting" -> "En attente"
        "question" -> "Question en attente"
        "failed" -> "Échec de l’exécution"
        "stopped" -> "Arrêté"
        "deleted" -> "Conversation supprimée"
        "missing" -> "Rapport absent"
        "invalid" -> "Rapport invalide"
        "complete" -> "Terminé"
        "blocked" -> "Bloqué"
        else -> "État inconnu"
    }

private fun testStatus(value: String?) =
    when (value) {
        "passed" -> "Réussi"
        "failed" -> "Échec"
        "skipped" -> "Non exécuté"
        else -> "Inconnu"
    }

private fun ComparisonResult.activeTrial() =
    state in listOf("queued", "running", "waiting", "question")

@Composable
internal fun ComparisonResults(
    vm: CairnViewModel,
    state: Workspace,
    chatId: String,
    readOnly: Boolean,
    openChat: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var comparison by remember(chatId) { mutableStateOf<ModelComparison?>(null) }
    var pendingRetries by remember(chatId) { mutableStateOf(emptySet<String>()) }
    var failure by remember(chatId) { mutableStateOf<String?>(null) }
    var revision by remember(chatId) { mutableIntStateOf(0) }
    Poll(
        chatId to revision,
        if (comparison?.candidates?.any { it.activeTrial() } == false) 20_000 else 3000,
    ) {
        val expected = revision
        try {
            val current = vm.api.getModelComparison(ChatInput(chatId = chatId))
            val pending = vm.comparisonReceipts.pendingRetries(state, current)
            if (expected == revision) {
                pendingRetries = pending
                comparison = current
                failure = null
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (expected == revision) {
                if (e is ApiException && e.status in listOf(401, 403, 404)) {
                    comparison = null
                    vm.report(e)
                }
                failure = "Comparaison indisponible. Actualisez pour réessayer."
            }
        }
    }

    fun act(action: String, candidate: String?) {
        vm.perform {
            val target = api
            val workspace = vm.state.value
            val requestId =
                if (action == "retry" && candidate != null) {
                    val id = comparisonReceipts.retry(workspace, candidate)
                    pendingRetries += candidate
                    id
                } else null
            val request =
                UpdateModelComparisonInput(
                    chatId = chatId,
                    action = action,
                    candidateId = candidate,
                    requestId = requestId,
                )
            val updated =
                try {
                    target.updateModelComparison(request)
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (e is ApiException && e.status in listOf(401, 403, 404)) comparison = null
                    revision++
                    throw e
                }
            pendingRetries = comparisonReceipts.pendingRetries(workspace, updated, request)
            // Supersede any read still in flight before rendering the new state.
            revision++
            comparison = updated
            failure = null
            if (
                action == "choose" && updated.selectedId != null && updated.selectedId == candidate
            ) {
                Analytics.comparisonChosen()
                if (lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))
                    openChat(updated.selectedId)
            }
        }
    }

    // Restore the scroll offset only once the content can accommodate it.
    val content =
        if (comparison == null) modifier else modifier.verticalScroll(rememberScrollState())
    Column(
        content.fillMaxWidth().padding(16.dp).testTag("comparison-results"),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Comparaison", Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
            TextButton(onClick = { revision++ }, enabled = !state.busy) { Text("Actualiser") }
        }
        failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        val current = comparison
        if (current == null) {
            if (failure == null) LinearProgressIndicator(Modifier.fillMaxWidth())
            return@Column
        }
        val enabled = !state.busy && failure == null
        ComparisonSummary(
            current,
            enabled,
            readOnly,
            openChat,
            ::act,
            pendingRetries,
        )
    }
}

@Composable
internal fun ComparisonSummary(
    current: ModelComparison,
    enabled: Boolean,
    readOnly: Boolean,
    openChat: (String) -> Unit,
    act: (String, String?) -> Unit,
    pendingRetries: Set<String> = emptySet(),
) {
    val (a, b) = current.candidates
    val writable = enabled && !readOnly
    val style = MaterialTheme.typography
    SelectionContainer { Text(current.task, style = style.bodyMedium) }
    Text("${current.branch} · ${current.revision}", style = style.labelLarge)
    Text(comparisonBudget(current.maxConcurrentTasks), style = style.bodyMedium)
    if (current.stopped) Text("Comparaison arrêtée")
    else if (current.selectedId == null && current.candidates.any { it.activeTrial() }) {
        OutlinedButton(onClick = { act("stop", null) }, enabled = enabled) { Text("Tout arrêter") }
    }
    if (readOnly) {
        Text(
            "Pour relancer une tâche ou choisir une solution, vous devez avoir accès à l’agent, à la délégation et au projet.",
            style = style.bodySmall,
        )
    } else if (current.selectedId == null && current.candidates.any { it.canChoose }) {
        Text(
            "Le choix est définitif. Vous continuerez dans la conversation et l’espace de travail du modèle choisi. L’autre solution restera séparée.",
            style = style.bodySmall,
        )
    }
    Text("Tests communs", style = style.titleMedium)
    Text(
        "Les modèles déclarent les tests et les modifications. Vérifiez les résultats dans leurs conversations. Coûts monétaires inconnus.",
        style = style.bodySmall,
    )
    current.tests.forEachIndexed { index, command ->
        val first = testStatus(a.tests.getOrNull(index))
        val second = testStatus(b.tests.getOrNull(index))
        Column {
            Text(command, style = style.labelLarge)
            Text(
                "A · $first     B · $second",
                color =
                    if (first != second) signal.warning
                    else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
    // A missing report cannot establish that the other candidate alone changed a file.
    val comparable = current.candidates.all { it.added != null && it.removed != null }
    val showGroups = comparable && current.candidates.any { it.files.isNotEmpty() }
    val shared = if (comparable) a.files.intersect(b.files.toSet()) else emptySet()
    if (showGroups) {
        Text("Fichiers communs", style = style.titleSmall)
        Text(shared.joinToString("\n").ifEmpty { "Aucun" }, style = style.bodyMedium)
    }

    current.candidates.forEachIndexed { index, item ->
        val letter = 'A' + index
        val selected = current.selectedId == item.chatId
        HorizontalDivider()
        Text(
            "$letter · ${comparisonState(item.state)}" +
                if (selected) " · Solution retenue" else "",
            style = style.titleMedium,
            modifier = Modifier.testTag("comparison-$letter"),
        )
        Text("Demande · ${item.requested.description()}", style = style.titleSmall)
        if (item.state == "deleted") return@forEachIndexed
        if (item.queuePaused == true) Text("File d’attente en pause", color = signal.warning)
        val observed =
            codingAgents.find { it.provider == item.observedProvider }?.label
                ?: item.observedProvider
                ?: "Moteur inconnu"
        val changed =
            item.observedProvider?.let { it != item.requested.provider } == true ||
                item.observedSelection?.let { it != item.requested.model } == true
        Text(
            "Observé · $observed · ${item.observedModel ?: "Modèle inconnu"}",
            color = if (changed) signal.warning else MaterialTheme.colorScheme.onSurface,
        )
        if (item.observedSelection != null && item.observedSelection != item.observedModel)
            Text("Sélection · ${item.observedSelection}", style = style.bodyMedium)
        if (changed) Text("Différent de la demande", color = signal.warning)
        if (item.observedProvider == "codex" || item.requested.provider == "codex") {
            val fallback =
                item.observedSpeed == STANDARD_SPEED &&
                    !item.requested.speed.isNullOrBlank() &&
                    item.requested.speed != STANDARD_SPEED
            val speed =
                when (item.observedSpeed) {
                    null -> "Inconnue"
                    STANDARD_SPEED -> if (fallback) "Repli sur Standard" else "Standard"
                    "unconfirmed" -> "Non confirmée, exécution en mode Standard possible"
                    else -> "${item.observedSpeed} demandé, sans garantie du fournisseur"
                }
            Text(
                "Vitesse Codex · $speed",
                style = style.bodyMedium,
                color = if (fallback) signal.warning else MaterialTheme.colorScheme.onSurface,
            )
        }
        val duration =
            item.durationMs?.let { "${it / 60_000} min ${it / 1000 % 60} s" } ?: "Durée inconnue"
        val tokens = item.tokens?.let { "$it jetons du fil Codex" } ?: "Consommation inconnue"
        Text("$duration · $tokens", style = style.bodyMedium)
        if (item.humanInput == true) Text("Intervention humaine", color = signal.warning)
        else if (item.intervened)
            Text("Saisie supplémentaire ou changement de modèle", color = signal.warning)
        else Text("Aucune intervention enregistrée")
        when (item.changedTests) {
            true -> Text("Dispositif de test modifié", color = signal.warning)
            false -> Text("Dispositif de test inchangé")
            null -> Text("Modifications du dispositif de test inconnues")
        }
        item.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (item.added != null && item.removed != null) {
            val count = item.files.size
            val files = if (count > 1) "$count fichiers" else "$count fichier"
            Text(
                "$files · +${item.added} / −${item.removed}",
                style = style.titleSmall,
            )
        } else Text("Modifications de fichiers inconnues")
        val unique = item.files.filterNot(shared::contains)
        if (showGroups || unique.isNotEmpty()) {
            Text(
                if (comparable) "Fichiers propres à $letter" else "Fichiers déclarés par $letter",
                style = style.titleSmall,
            )
            Text(unique.joinToString("\n").ifEmpty { "Aucun" }, style = style.bodyMedium)
        }
        item.report?.let { report ->
            var expand by rememberSaveable(item.chatId) { mutableStateOf(false) }
            SelectionContainer { Text(if (expand) report else report.take(600)) }
            if (report.length > 600)
                TextButton(onClick = { expand = !expand }) {
                    Text(if (expand) "Réduire" else "Lire le rapport entier")
                }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TextButton(onClick = { openChat(item.chatId) }) { Text("Ouvrir $letter") }
            if (!current.stopped && !selected && item.activeTrial())
                TextButton(onClick = { act("stop", item.chatId) }, enabled = enabled) {
                    Text("Arrêter $letter")
                }
            if (item.canRetry)
                OutlinedButton(onClick = { act("retry", item.chatId) }, enabled = writable) {
                    Text(
                        if (item.chatId in pendingRetries) "Réessayer la relance de $letter"
                        else "Relancer $letter"
                    )
                }
        }
        if (item.canChoose && !selected)
            Button(
                onClick = { act("choose", item.chatId) },
                enabled = writable,
                modifier = Modifier.testTag("comparison-choose-$letter"),
            ) {
                Text("Continuer avec cette solution")
            }
    }
}
