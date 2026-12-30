@file:OptIn(ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.CodingAgentPreferences
import build.cairn.contracts.ComparisonBase
import build.cairn.contracts.ComparisonCandidate
import build.cairn.contracts.PreviewModelComparisonInput
import build.cairn.contracts.StartModelComparisonInput
import build.cairn.contracts.previewModelComparison
import build.cairn.contracts.startModelComparison
import java.util.UUID
import kotlinx.serialization.Serializable

// Only providers accepted by ComparisonCandidate can be offered or restored from a draft.
internal val comparisonProviders = setOf("codex", "claude", "opencode", "antigravity")
private val comparisonAgents = codingAgents.filter { it.provider in comparisonProviders }

@Serializable
internal data class ComparisonChoice(
    val provider: String,
    val model: String = "",
    val reasoning: String = "",
    val speed: String = "",
) {
    fun defaults(agent: Agent, catalog: ModelCatalog): CodingAgentPreferences {
        val own = agent.takeIf { it.provider == provider }
        val preferences = agent.codingAgentDefaults?.get(provider) ?: catalog.nativeDefaults
        return CodingAgentPreferences(
            model = own?.model.orEmpty().ifBlank { preferences?.model.orEmpty() },
            reasoning =
                if (model.isNotBlank()) ""
                else own?.reasoning.orEmpty().ifBlank { preferences?.reasoning.orEmpty() },
            speed = own?.speed.orEmpty().ifBlank { preferences?.speed.orEmpty() },
        )
    }

    /** Pin the defaults that the picker actually displays. */
    fun resolve(agent: Agent, catalog: ModelCatalog): ComparisonCandidate? {
        if (provider !in comparisonProviders || agent.provider !in comparisonProviders) return null

        val defaults = defaults(agent, catalog)
        val entry = selectedModel(catalog, model, defaults.model, provider)
        val name = model.ifBlank { defaults.model.ifBlank { entry?.model.orEmpty() } }
        if (name.isBlank() || name.codePointCount(0, name.length) > 120) return null
        return ComparisonCandidate(
            provider = provider,
            model = name,
            reasoning =
                reasoning
                    .ifBlank { defaults.reasoning }
                    .ifBlank {
                        // A merged catalog may retain a default outside the common efforts.
                        entry?.defaultReasoningEffort?.takeIf { level ->
                            level.isNotBlank() &&
                                entry.supportedReasoningEfforts.any { it.reasoningEffort == level }
                        }
                    },
            speed =
                resumeSelectionSpeed(provider, entry, speed, defaults.speed).ifBlank {
                    null
                },
        )
    }
}

@Composable
private fun CandidatePicker(
    vm: CairnViewModel,
    state: Workspace,
    agent: Agent,
    label: String,
    choice: ComparisonChoice,
    change: (ComparisonChoice) -> Unit,
) {
    val provider = choice.provider
    val catalog = state.modelCatalogs[provider]
    val defaults = choice.defaults(agent, state.modelCatalog(provider))
    val availability =
        when {
            catalog == null || catalog.stale || catalog.error.isNotBlank() ->
                "disponibilité inconnue"
            !catalog.connected -> "compte déconnecté"
            else -> "compte connecté"
        }
    Text("$label · $availability", style = MaterialTheme.typography.titleSmall)
    ModelPicker(
        catalog = state.modelCatalog(provider),
        model = choice.model,
        reasoning = choice.reasoning,
        speed = choice.speed,
        enabled = !state.busy,
        field = true,
        offeredAgents = comparisonAgents,
        inherit = true,
        defaultModel = defaults.model,
        defaultReasoning = defaults.reasoning,
        defaultSpeed = defaults.speed,
        provider = provider,
        changeProvider = { change(ComparisonChoice(it)) },
        changeSpeed = { change(choice.copy(speed = it)) },
        catalogs = state.modelCatalogs,
        refresh = { vm.refreshModels(provider) },
        refreshCatalog = { vm.refreshModels(it, availabilityOnly = true) },
        searchCatalog = { vm.refreshModels(it) },
    ) { model, reasoning ->
        change(choice.copy(model = model, reasoning = reasoning))
    }
}

internal fun ComparisonCandidate.description() =
    listOfNotNull(providerLabel(provider), model, reasoning?.let(::effortLabel), speed)
        .joinToString(" · ")

internal fun StartModelComparisonInput.safeComparisonText() =
    !sensitiveText.containsMatchIn(task) && tests.none { sensitiveText.containsMatchIn(it) }

internal fun ComposerState.requireComparisonDraft(
    vm: CairnViewModel,
    key: String,
    request: StartModelComparisonInput,
) {
    require(ready && request.safeComparisonText()) {
        "Retirez les passages sensibles de la consigne et des tests."
    }
    val held = vm.chatDrafts[key]
    require(
        !vm.hasComposerTools(key) &&
            attachments.isEmpty() &&
            rejected.isEmpty() &&
            editing == null &&
            createdId == null &&
            !planning &&
            goalCommand(text) == null &&
            text.trim() == request.task &&
            agent == request.agentId &&
            project == request.projectId &&
            held != null &&
            held.submissionId == submissionId &&
            held.text == text &&
            held.attachments.isEmpty() &&
            held.rejected.isEmpty() &&
            vm.receiptFor(key, submissionId) == null
    ) {
        "Le brouillon a changé. Vérifiez la consigne avant de comparer les modèles."
    }
}

@Composable
internal fun CompareModels(
    vm: CairnViewModel,
    state: Workspace,
    agent: Agent,
    project: Project,
    composer: ComposerState,
    provider: String,
    draftKey: String,
    open: () -> Boolean,
    openChat: (String) -> Unit,
) {
    var sheet by rememberSaveable(agent.id, project.id) { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    TextButton(
        onClick = {
            focus.clearFocus()
            vm.clearMessage()
            sheet = true
        },
        enabled = !state.busy,
        modifier = Modifier.testTag("compare-models"),
    ) {
        Text("Comparer des modèles")
    }
    if (!sheet) return

    // Review consent covers an ordinary send only. Both trials receive the visible markers.
    val task = composer.text.trim()
    val problem =
        when {
            !composer.ready || sensitiveText.containsMatchIn(task) ->
                "Retirez les passages sensibles avant de comparer les modèles."
            composer.planning || goalCommand(task) != null ->
                "Utilisez une consigne simple, sans plan ni objectif."
            composer.attachments.isNotEmpty() || composer.rejected.isNotEmpty() ->
                "Retirez les pièces jointes pour comparer les modèles."
            task.isBlank() || task.codePointCount(0, task.length) > 40_000 ->
                "Écrivez une consigne de 1 à 40 000 caractères."
            else -> null
        }
    val busy by rememberUpdatedState(state.busy)
    ModalBottomSheet(
        onDismissRequest = { if (!busy) sheet = false },
        sheetState =
            rememberModalBottomSheetState(
                skipPartiallyExpanded = true,
                confirmValueChange = { it != SheetValue.Hidden || !busy },
            ),
    ) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "Comparer des modèles",
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.titleLarge,
                )
                ActionIcon("Fermer", CairnIcons.Close, enabled = !busy) { sheet = false }
            }
            Text("${agent.name} · ${project.name} · ${project.baseBranch}")
            if (problem != null) {
                Text(problem, color = MaterialTheme.colorScheme.error)
                return@Column
            }
            Text(task, style = MaterialTheme.typography.bodyMedium)
            if (hiddenMarker.containsMatchIn(task))
                Text(
                    "Les passages masqués restent masqués pour les deux modèles, même si vous avez choisi de les inclure dans un message.",
                    style = MaterialTheme.typography.bodySmall,
                )
            val previous =
                composer.comparison?.takeIf {
                    it.task == task && it.agentId == agent.id && it.projectId == project.id
                }
            var preview by
                remember(task, agent.id, project.id) {
                    mutableStateOf<Pair<ComparisonBase, StartModelComparisonInput>?>(null)
                }
            val launch = previous ?: preview?.second
            val holder = rememberSaveableStateHolder()
            if (launch == null) {
                holder.SaveableStateProvider("options") {
                    ComparisonSetup(vm, state, agent, project, composer, provider, task) {
                        base,
                        request ->
                        preview = base to request
                    }
                }
            } else {
                if (previous != null) {
                    Text(
                        "Envoi non confirmé. Réessayez la même demande pour retrouver la comparaison sans doublon."
                    )
                }
                Text(
                    "${preview?.first?.branch ?: project.baseBranch} · ${launch.revision}",
                    style = MaterialTheme.typography.labelLarge,
                )
                launch.candidates.forEachIndexed { index, candidate ->
                    Text("${'A' + index} · ${candidate.description()}")
                }
                Text("Tests communs", style = MaterialTheme.typography.titleSmall)
                launch.tests.forEach { Text(it) }
                val timeLimit =
                    if (agent.timeoutMinutes > 0) "${agent.timeoutMinutes} min par tâche"
                    else "Sans limite de temps"
                Text("${comparisonBudget(launch.maxConcurrentTasks)} · $timeLimit")
                Text(
                    "Les deux tâches utilisent vos quotas et des copies séparées de la même révision. Aucune fusion automatique. Demandez uniquement des tests locaux. Chaque modèle déclare ses résultats."
                )
                state.error?.let { ErrorNotice(it, vm::clearMessage) }
                Button(
                    onClick = {
                        vm.perform {
                            sendingDraft(draftKey) {
                                val receipt =
                                    composer.reserveComparison(vm, draftKey, launch, open())
                                val target = api
                                val parent =
                                    comparisonReceipts.launch(vm.state.value, launch) { request ->
                                        // A picker result can arrive during the request ID lookup.
                                        composer.requireComparisonDraft(vm, draftKey, request)
                                        composer.comparison = request
                                        draftProgress(draftKey, open()) {
                                            it.copy(comparison = request)
                                        }
                                        try {
                                            target.startModelComparison(request)
                                        } catch (e: ApiException) {
                                            if (e.status == 410) {
                                                composer.comparison = null
                                                preview = null
                                                draftProgress(draftKey, open()) {
                                                    it.copy(comparison = null)
                                                }
                                            }
                                            throw e
                                        }
                                    }
                                Analytics.comparisonStarted(
                                    launch.maxConcurrentTasks,
                                    launch.tests.size,
                                )
                                draftSent(draftKey, receipt, open())
                                composer.acknowledge(receipt)
                                sheet = false
                                if (open()) openChat(parent.chatId)
                                else draftSentTo(draftKey, parent.chatId)
                            }
                        }
                    },
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth().testTag("comparison-start"),
                ) {
                    Text(
                        if (previous == null) "Lancer la comparaison"
                        else "Réessayer la même demande"
                    )
                }
                TextButton(
                    onClick = {
                        vm.clearMessage()
                        composer.comparison = null
                        preview = null
                    },
                    enabled = !busy,
                ) {
                    Text(if (previous == null) "Modifier" else "Préparer une autre comparaison")
                }
            }
        }
    }
}

internal fun comparisonBudget(maximum: Int) =
    if (maximum == 1) "Une tâche à la fois" else "Deux tâches en parallèle au maximum"

@Composable
private fun ComparisonSetup(
    vm: CairnViewModel,
    state: Workspace,
    agent: Agent,
    project: Project,
    composer: ComposerState,
    provider: String,
    task: String,
    ready: (ComparisonBase, StartModelComparisonInput) -> Unit,
) {
    var first by
        rememberForm(ComparisonChoice(provider, composer.model, composer.reasoning, composer.speed))
    val other =
        comparisonAgents
            .firstOrNull {
                it.provider != provider && state.modelCatalogs[it.provider]?.connected == true
            }
            ?.provider ?: provider
    var second by rememberForm(ComparisonChoice(other))
    var commands by
        rememberSaveable(
            stateSaver =
                Saver<String, String>(
                    save = { protectedComment(it) },
                    restore = { protectedComment(it) },
                )
        ) {
            mutableStateOf("")
        }
    var parallel by rememberSaveable { mutableStateOf(false) }
    val candidates =
        listOf(first, second).mapNotNull { it.resolve(agent, state.modelCatalog(it.provider)) }
    val tests = commands.lines().map(String::trim).filter(String::isNotEmpty)
    val issue =
        when {
            candidates.size != 2 -> "Sélectionnez un modèle pour chaque candidat."
            candidates.first() == candidates.last() ->
                "Les deux configurations doivent être différentes."
            tests.size !in 1..8 || tests.any { it.codePointCount(0, it.length) > 500 } ->
                "Indiquez de 1 à 8 commandes de 500 caractères maximum."
            tests.any { sensitiveText.containsMatchIn(it) } ->
                "Retirez les passages sensibles des tests."
            else -> null
        }
    CandidatePicker(vm, state, agent, "Candidat A", first) { first = it }
    CandidatePicker(vm, state, agent, "Candidat B", second) { second = it }
    val (input, change) = protectedEditor(commands) { commands = it }
    OutlinedTextField(
        value = input,
        onValueChange = change,
        label = { Text("Tests communs") },
        supportingText = { Text("Une commande locale par ligne") },
        enabled = !state.busy,
        modifier = Modifier.fillMaxWidth().testTag("comparison-tests"),
        minLines = 2,
    )
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Autoriser deux tâches en parallèle", Modifier.weight(1f))
        Switch(checked = parallel, onCheckedChange = { parallel = it }, enabled = !state.busy)
    }
    if (issue != null) Text(issue, style = MaterialTheme.typography.bodySmall)
    state.error?.let { ErrorNotice(it, vm::clearMessage) }
    Button(
        enabled = !state.busy && issue == null,
        modifier = Modifier.fillMaxWidth().testTag("comparison-preview"),
        onClick = {
            vm.perform {
                val base =
                    api.previewModelComparison(
                        PreviewModelComparisonInput(
                            agentId = agent.id,
                            projectId = project.id,
                            candidates = candidates,
                        )
                    )
                ready(
                    base,
                    StartModelComparisonInput(
                        agentId = agent.id,
                        projectId = project.id,
                        candidates = candidates,
                        revision = base.revision,
                        requestId = UUID.randomUUID().toString(),
                        task = task,
                        tests = tests,
                        maxConcurrentTasks = if (parallel) 2 else 1,
                    ),
                )
            }
        },
    ) {
        Text("Vérifier la révision et les modèles")
    }
}
