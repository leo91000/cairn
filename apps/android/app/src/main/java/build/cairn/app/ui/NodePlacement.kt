package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Info
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.ConfigurePlacementInput
import build.cairn.contracts.ConversationPlacement as Placement
import build.cairn.contracts.GetPlacementInput
import build.cairn.contracts.MoveToNodeInput
import build.cairn.contracts.PlacementSelection
import build.cairn.contracts.configureConversationPlacement
import build.cairn.contracts.getConversationPlacement
import build.cairn.contracts.moveConversationToNode
import kotlinx.coroutines.delay

private val nodeStates =
    mapOf(
        "waiting-for-node" to "En attente d’une node compatible",
        "updating" to "Mise à jour de la node",
    )

@Composable
fun NodePlacement(
    vm: CairnViewModel,
    execution: ConversationExecution,
    showCurrent: Boolean = false,
) {
    val chatId = execution.chatId
    val exclusive = execution.suspendedByExclusive.takeIf { execution.active }
    var expanded by remember(chatId) { mutableStateOf(false) }
    var moving by remember(chatId) { mutableStateOf(false) }
    var confirmMove by remember(chatId) { mutableStateOf(false) }
    var loaded by remember(chatId) { mutableStateOf(false) }
    var savedMode by remember(chatId) { mutableStateOf("automatic") }
    var savedNode by remember(chatId) { mutableStateOf("") }
    var placement by remember(chatId) { mutableStateOf(Placement(emptyList(), null, null)) }
    var mode by remember(chatId) { mutableStateOf("automatic") }
    var selected by remember(chatId) { mutableStateOf(execution.nodeId.orEmpty()) }
    var destination by remember(chatId) { mutableStateOf("") }
    var busy by remember(chatId) { mutableStateOf(false) }
    var error by remember(chatId) { mutableStateOf<String?>(null) }
    var saved by remember(chatId) { mutableStateOf<String?>(null) }
    var privilegeError by remember(chatId) { mutableStateOf(false) }
    var placementRevision by remember(chatId) { mutableIntStateOf(0) }
    LaunchedEffect(chatId, placementRevision) {
        try {
            placement = vm.api.getConversationPlacement(GetPlacementInput(chatId))
            mode =
                if (placement.pinnedNodeId != null) "fixed"
                else if (placement.preferredNodeId != null) "preferred" else "automatic"
            selected =
                placement.pinnedNodeId ?: placement.preferredNodeId ?: execution.nodeId.orEmpty()
            savedMode = mode
            savedNode = selected
            loaded = true
            destination = placement.nodes.firstOrNull { it.id != execution.nodeId }?.id.orEmpty()
        } catch (e: Exception) {
            error = e.message
        }
    }
    LaunchedEffect(chatId, expanded, execution.executionBackend) {
        if (!expanded || execution.executionBackend != "native") return@LaunchedEffect
        while (true) {
            try {
                val current = vm.api.getConversationPlacement(GetPlacementInput(chatId))
                // Keep unsaved placement choices while refreshing observed privileges.
                placement = placement.copy(nodes = current.nodes)
                privilegeError = false
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (_: Exception) {
                privilegeError = true
            }
            delay(3000)
        }
    }
    // With only the master runner there is nothing to choose, so stay out of the way unless
    // something happens.
    val relevant =
        (execution.nodeId != null && execution.nodeId != LOCAL_NODE_ID) ||
            placement.nodes.any { !it.local } ||
            execution.nodeState != null ||
            execution.capacityWaitUntil != null ||
            execution.storage?.mode == "vm-image" ||
            exclusive != null ||
            error != null
    if (!relevant && !showCurrent) return
    val currentNode = placement.nodes.find { it.id == execution.nodeId }
    val current =
        currentNode?.name
            ?: if (execution.nodeId == LOCAL_NODE_ID) "Runner du master" else "Node inconnue"
    if (!relevant) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 6.dp),
            verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
        ) {
            Text("Node", Modifier.weight(1f))
            Text(
                current,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        return
    }

    fun request(block: suspend CairnViewModel.() -> Unit, done: String) {
        busy = true
        error = null
        saved = null
        vm.perform {
            try {
                block()
                saved = done
            } catch (e: Exception) {
                error = e.message
            } finally {
                busy = false
            }
        }
    }
    val pending = execution.storage?.waitingFor != null
    val sync =
        when {
            execution.storage?.waitingFor != null -> storageState(execution.storage.waitingFor)
            exclusive != null -> "Suspendue pour une réservation exclusive"
            execution.nodeState != null -> nodeStates[execution.nodeState] ?: execution.nodeState
            execution.capacityWaitUntil != null -> "En attente de capacité"
            else -> "Disque local"
        }
    val tone =
        when {
            pending -> signal.warning
            exclusive != null -> signal.warning
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        }
    OutlinedCard(onClick = { expanded = true }, modifier = Modifier.fillMaxWidth()) {
        ListItem(
            headlineContent = {
                Text("Node : $current", style = MaterialTheme.typography.titleSmall)
            },
            supportingContent = {
                Column {
                    Text(sync, color = tone, style = MaterialTheme.typography.bodySmall)
                }
            },
            trailingContent = { Icon(Icons.Default.Info, "Détails d’exécution") },
        )
    }
    if (expanded)
        DetailSheet("Node d’exécution", { expanded = false }) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(current, style = MaterialTheme.typography.titleMedium)
                if (execution.executionBackend == "native")
                    Text(
                        "Dernière exécution : ${nativeModeLabel(execution.nativeMode?.mode ?: "protected")} · GPU partagé"
                    )
                if (execution.executionBackend == "native") {
                    val notice =
                        when {
                            privilegeError ->
                                "Impossible de confirmer les privilèges actuels de la node."
                            currentNode?.nativeModeStatus == "failed" ->
                                "Échec du basculement ; les privilèges actuels ne sont pas confirmés. Les nouveaux placements sont bloqués."
                            currentNode?.nativeModeStatus == "pending" ->
                                "Basculement en cours ; les privilèges actuels ne sont pas confirmés. Les nouveaux placements sont bloqués."
                            currentNode?.nativeModeStatus == "applied" ->
                                "Mode de node confirmé : ${nativeModeLabel(currentNode.nativeModeObserved?.mode ?: currentNode.nativeModeRequest?.mode ?: "protected")}"
                            else -> null
                        }
                    if (notice != null) Text(notice)
                }
                if (execution.executionBackend == "native" && execution.storage?.mode == "native")
                    Text(
                        "Sauvegarde entre les tours",
                        style = MaterialTheme.typography.bodySmall,
                    )
                if (execution.executionBackend != "native" && execution.storage?.mode == "vm-image")
                    Text(
                        "Image disque locale de la VM",
                        style = MaterialTheme.typography.bodySmall,
                    )
            }
            exclusive?.let { reservation ->
                Panel {
                    Text(
                        "Suspendue pour une réservation exclusive",
                        style = MaterialTheme.typography.titleSmall,
                    )
                    Text(reservation.reason)
                    Text(exclusiveReservationState(reservation.state))
                    reservation.expiresAt?.let { Text("Réservation jusqu’au ${date(it)}") }
                    Text(
                        "La reprise est automatique après la libération, dès que la node est disponible."
                    )
                }
            }
            Panel {
                Text("Stockage local", style = MaterialTheme.typography.titleSmall)
                Text(sync, color = tone)
                execution.storage?.localBytes?.let { local ->
                    Text(
                        "${formatBytes(local)} sur cette node",
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                execution.capacityWaitUntil?.let { Text("Attente de capacité jusqu’à ${date(it)}") }
            }
            if (savedMode == "fixed")
                Text(
                    "Node fixe : aucune bascule automatique ailleurs.",
                    style = MaterialTheme.typography.bodySmall,
                )
            BackendMigration(vm, chatId) { placementRevision++ }
            Text("Où elle tournera la prochaine fois", style = MaterialTheme.typography.titleSmall)
            SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                listOf("automatic" to "Automatique", "preferred" to "Préférer", "fixed" to "Fixer")
                    .forEachIndexed { index, (value, label) ->
                        SegmentedButton(
                            selected = mode == value,
                            onClick = { mode = value },
                            enabled = loaded && !busy,
                            shape = SegmentedButtonDefaults.itemShape(index, 3),
                        ) {
                            Text(label)
                        }
                    }
            }
            if (mode != "automatic")
                Choice("Node", selected, placement.nodes.map { it.id to it.name }) {
                    if (!busy) selected = it
                }
            Text(
                when (mode) {
                    "preferred" ->
                        "Utilise cette node si elle est disponible, sinon reprend ailleurs."
                    "fixed" -> "Attend cette machine, sans bascule automatique."
                    else ->
                        "Choisit la node autorisée avec des slots libres et des ressources disponibles."
                } + " Cela ne déplace pas la conversation maintenant.",
                style = MaterialTheme.typography.bodySmall,
            )
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (placement.nodes.any { it.id != execution.nodeId })
                    OutlinedButton(onClick = { moving = true }, modifier = Modifier.weight(1f)) {
                        Text("Déplacer…")
                    }
                Button(
                    modifier = Modifier.weight(1f),
                    enabled =
                        loaded &&
                            !busy &&
                            (mode != savedMode || (mode != "automatic" && selected != savedNode)) &&
                            (mode == "automatic" || selected.isNotEmpty()),
                    onClick = {
                        request(
                            {
                                val requestedMode = mode
                                val requestedNode = selected
                                api.configureConversationPlacement(
                                    ConfigurePlacementInput(
                                        chatId,
                                        PlacementSelection(
                                            if (mode == "fixed") selected else null,
                                            if (mode == "preferred") selected else null,
                                        ),
                                    )
                                )
                                savedMode = requestedMode
                                savedNode = requestedNode
                            },
                            "Préférence enregistrée. Elle s’applique au prochain démarrage ou à la prochaine reprise.",
                        )
                    },
                ) {
                    Text("Enregistrer")
                }
            }
            saved?.let { Text(it) }
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        }
    val others = placement.nodes.filter { it.id != execution.nodeId }
    if (moving)
        DetailSheet("Déplacer vers une autre node", { moving = false }) {
            Choice(
                "Destination",
                destination,
                others.map {
                    it.id to
                        "${it.name} · ${if (it.capabilities.backend == "native") "Natif" else "VM Firecracker"}"
                },
            ) {
                if (!busy) destination = it
            }
            TextButton(
                enabled = !busy && destination.isNotEmpty(),
                onClick = {
                    if (!execution.environmentExpired) confirmMove = true
                    else
                        request(
                            {
                                api.moveConversationToNode(
                                    MoveToNodeInput(chatId = chatId, nodeId = destination)
                                )
                                Analytics.track("conversation_node_changed")
                                moving = false
                            },
                            "Destination enregistrée.",
                        )
                },
            ) {
                Text("Déplacer maintenant")
            }
            Text(
                "Le changement de node fait expirer l’environnement de travail. La première admission attend la capacité sur la destination tant qu’elle reste autorisée.",
                style = MaterialTheme.typography.bodySmall,
            )
            saved?.let { Text(it) }
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        }
    if (confirmMove)
        Confirm(
            title = "Changer de node ?",
            description =
                "Les fichiers de travail de cette conversation seront perdus. L’historique, les pièces jointes et les artefacts sont conservés. Le tour en cours s’arrête et les questions ouvertes sont closes. L’attente d’un tour déjà terminé peut reprendre sur la destination. Si un tour s’arrête avec une attente en cours, Cairn conserve l’attente, les résultats enregistrés et les messages en file jusqu’à votre prochain message.",
            busy = busy,
            error = error,
            dismiss = { confirmMove = false },
        ) {
            request(
                {
                    api.moveConversationToNode(
                        MoveToNodeInput(
                            chatId = chatId,
                            nodeId = destination,
                            discardWorkingFiles = true,
                        )
                    )
                    Analytics.track("conversation_node_changed")
                    confirmMove = false
                    moving = false
                },
                "Changement de node demandé.",
            )
        }
}

private fun storageState(state: String): String =
    when (state) {
        "disk-space" -> "En pause : espace disque insuffisant"
        "storage-observation" -> "En pause : vérification du stockage"
        else -> state
    }
