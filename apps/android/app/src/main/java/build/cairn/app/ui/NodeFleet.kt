package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import java.text.Collator
import java.util.Date
import kotlin.math.roundToInt

private fun ExecutionNode.isNative() = capabilities.backend == NATIVE_BACKEND

/** The confirmed privileges when known, otherwise the requested ones. */
private fun ExecutionNode.isAdministrator() =
    isNative() && (nativeModeObserved?.mode ?: nativeModeRequest?.mode) == "administrator"

/** How conversations run on the machine. */
internal fun machineRuntime(node: ExecutionNode): String {
    val runtime =
        when {
            node.isAdministrator() -> "Natif · admin"
            node.isNative() -> "Natif"
            else -> "VM Firecracker"
        }
    return if (node.local) "Runner du master · $runtime" else runtime
}

private fun machineIcon(node: ExecutionNode) =
    if (node.isNative()) CairnIcons.Terminal else CairnIcons.Server

private fun NodeHealth.alarms() =
    state == NodeHealthState.OFFLINE || state == NodeHealthState.ATTENTION

private fun slotsLine(node: ExecutionNode) =
    "${freeSlots(node)} slots libres sur ${slotCapacity(node)} · ${node.occupiedSlots} occupés"

/**
 * By name: the server puts the machine that reported last first, moving the cards at every poll.
 */
internal fun machineOrder(nodes: List<ExecutionNode>): List<ExecutionNode> =
    nodes.sortedWith(compareBy(machineNames, ExecutionNode::name).thenBy { it.id })

private val nameParts = Regex("\\d+|\\D+")

/**
 * As on the web: « host-2 » before « host-10 »; case and accents only part names otherwise equal.
 */
private val machineNames =
    Comparator<String> { a, b ->
        compareNames(a, b, Collator.PRIMARY).takeIf { it != 0 }
            ?: compareNames(a, b, Collator.TERTIARY)
    }

private fun compareNames(a: String, b: String, strength: Int): Int {
    val letters = Collator.getInstance().apply { this.strength = strength }
    val left = nameParts.findAll(a).map { it.value }.toList()
    val right = nameParts.findAll(b).map { it.value }.toList()
    return left.zip(right).firstNotNullOfOrNull { (one, other) ->
        val order =
            if (one[0].isDigit() && other[0].isDigit())
                one.toBigInteger().compareTo(other.toBigInteger())
            else letters.compare(one, other)
        order.takeIf { it != 0 }
    } ?: left.size.compareTo(right.size)
}

/** The conversations holding a slot of [node] that this account can open, latest first. */
internal fun machineConversations(node: ExecutionNode, chats: List<Chat>?): List<Chat> {
    val holding = node.occupiedBy.orEmpty().toSet()
    return chats.orEmpty().filter { it.id in holding }.sortedByDescending { it.lastActivityAt ?: 0 }
}

/** Why a conversation that holds a slot is not working, or null while it works. */
internal fun slotState(chat: Chat): String? {
    val account = chat.accountRequired?.ifBlank { null }
    return when {
        chat.pendingQuestions == 1L -> "Une question vous attend"
        chat.pendingQuestions > 1 -> "${chat.pendingQuestions} questions vous attendent"
        chat.status in setOf("running", "queued") && account != null ->
            "Compte ${providerLabel(account)} requis pour continuer"
        // Pausing only holds what comes next, and a turn that failed pauses what follows it.
        chat.status in setOf("failed", "interrupted", "cancelled") -> statusLabel(chat.status)
        chat.paused && chat.status != "running" -> "En pause"
        chat.exclusiveSuspended -> "Suspendue"
        isQuotaWait(chat.status, chat.accountWaitReason, account) -> "En attente de quota"
        chat.status == "running" -> null
        chat.status == "succeeded" &&
            chat.outcome?.status == "blocked" &&
            (chat.unread || chat.wakeup == null) -> "Bloquée · ${chat.outcome.reason}"
        chat.status == "succeeded" && chat.wakeup != null -> "Reprise prévue"
        else -> statusLabel(chat.status)
    }
}

/** One machine of the fleet: its state, what runs on it, what it has left and who may use it. */
@Composable
internal fun MachineCard(
    node: ExecutionNode,
    health: NodeHealth,
    live: Boolean,
    conversations: List<Chat> = emptyList(),
    open: () -> Unit,
) {
    SignalCard(
        Modifier.fillMaxWidth().testTag("machine-${node.id}"),
        onClick = open,
        padding = PaddingValues(16.dp),
    ) {
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val stacked = maxWidth.value / LocalDensity.current.fontScale < 240
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (stacked) NodeHealthPill(health)
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        // Large text needs the width of the mark.
                        if (!stacked) RowMark(machineIcon(node))
                        Column(Modifier.weight(1f)) {
                            Text(
                                node.name,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                machineRuntime(node),
                                style = MaterialTheme.typography.bodySmall,
                                color =
                                    if (node.isAdministrator()) signal.warning
                                    else MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        if (!stacked) NodeHealthPill(health)
                    }
                }
            }
            HealthDetail(node, health, live)
            if (live) MachineWork(conversations)
            if (live)
                node.usage?.let { usage ->
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        UsageMeter(
                            "Mémoire",
                            usage.memoryMiB,
                            node.limits.memoryMiB.toLong(),
                            Modifier.weight(1f),
                        )
                        UsageMeter(
                            "Disque",
                            usage.diskMiB,
                            node.limits.diskMiB,
                            Modifier.weight(1f),
                        )
                    }
                }
            if (node.agents.isNotEmpty())
                Text(
                    if (node.agents.size == 1) "1 agent autorisé"
                    else "${node.agents.size} agents autorisés",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
        }
    }
}

/** What runs on the machine, in one line of its card: its page lists every conversation. */
@Composable
private fun MachineWork(conversations: List<Chat>) {
    val latest = conversations.firstOrNull() ?: return
    val others = conversations.size - 1
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        AgentAvatar(latest.agentName, latest.agentId, size = 26.dp)
        Column(Modifier.weight(1f)) {
            Text(
                when (others) {
                    0 -> latest.title
                    1 -> "${latest.title} et 1 autre"
                    else -> "${latest.title} et $others autres"
                },
                style = MaterialTheme.typography.bodyMedium,
            )
            slotState(latest)?.let { Note(it) }
        }
    }
}

/** Why the machine is in its state, then its slots when the sentence does not count them. */
@Composable
private fun HealthDetail(node: ExecutionNode, health: NodeHealth, live: Boolean) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(
            health.detail,
            style = MaterialTheme.typography.bodyMedium.copy(lineBreak = LineBreak.Heading),
            color = if (health.alarms()) signal.attention else MaterialTheme.colorScheme.onSurface,
        )
        if (
            live &&
                health.state != NodeHealthState.READY &&
                (health.state != NodeHealthState.FULL || node.occupiedSlots != slotCapacity(node))
        )
            Note(slotsLine(node))
    }
}

/**
 * Free slots over the machines taking work, for the « Capacité » section. A pending privilege
 * request asks for the owner without stopping placements.
 */
internal fun fleetCapacity(
    nodes: List<ExecutionNode>,
    health: (ExecutionNode) -> NodeHealth,
): String {
    val open = nodes.filter {
        !it.revoked && health(it.copy(nativeModeProposal = null)).state == NodeHealthState.READY
    }
    val free = open.sumOf(::freeSlots)
    return when {
        open.isEmpty() -> "Aucune machine ne prend de nouveaux travaux"
        free == 1L -> "1 slot libre maintenant"
        else -> "$free slots libres maintenant"
    }
}

/** What the page of a machine lets its owner do. */
internal class MachineActions(
    val configure: () -> Unit,
    val accept: (Boolean) -> Unit,
    val storage: () -> Unit,
    val clean: () -> Unit,
    val reviewAgents: () -> Unit,
    val switchBackend: () -> Unit,
    val revoke: () -> Unit,
    val release: (ExclusiveReservation) -> Unit,
    val openChat: (String) -> Unit,
    val openAgents: () -> Unit,
    val changed: suspend () -> Unit,
)

@Composable
internal fun MachinePage(
    vm: CairnViewModel,
    state: Workspace,
    node: ExecutionNode,
    health: NodeHealth,
    live: Boolean,
    clock: Long?,
    diagnostics: List<String>,
    conversations: List<Chat>,
    actions: MachineActions,
    back: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    val administrator = node.nativeModeRequest?.mode == "administrator"
    SignalPage(
        node.name,
        back,
        Modifier.testTag("machine"),
        subtitle = machineRuntime(node),
        action = {
            if (node.local) Spacer(Modifier.size(48.dp))
            else
                Box {
                    RoundAction("Actions de la machine", CairnIcons.More) { menu = true }
                    DropdownMenu(menu, { menu = false }) {
                        DropdownMenuItem(
                            text = {
                                Text(if (node.isNative()) "Passer en VM" else "Passer en natif")
                            },
                            leadingIcon = { Icon(CairnIcons.Move, null) },
                            onClick = {
                                menu = false
                                actions.switchBackend()
                            },
                        )
                        DropdownMenuItem(
                            text = {
                                Text("Révoquer", color = MaterialTheme.colorScheme.error)
                            },
                            leadingIcon = {
                                Icon(
                                    CairnIcons.Trash,
                                    null,
                                    tint = MaterialTheme.colorScheme.error,
                                )
                            },
                            onClick = {
                                menu = false
                                actions.revoke()
                            },
                        )
                    }
                }
        },
    ) {
        MachineState(node, health, live, clock, diagnostics)
        node.exclusiveReservation?.let {
            Spacer(Modifier.height(12.dp))
            ReservationCard(it, state.busy, actions)
        }

        // A machine out of contact no longer says what is on it.
        if (live && conversations.isNotEmpty()) {
            SignalSection("Sur ses slots", conversations.size)
            conversations.forEachIndexed { index, chat ->
                key(chat.id) {
                    if (index > 0) RowDivider()
                    SignalRow(
                        chat.title,
                        listOfNotNull(chat.agentName, chat.projectName, slotState(chat))
                            .joinToString(" · "),
                        leading = { AgentAvatar(chat.agentName, chat.agentId, size = 40.dp) },
                        onClick = { actions.openChat(chat.id) },
                    )
                }
            }
        }

        SignalSection("Réglages")
        SwitchRow(
            "Accepter de nouveaux travaux",
            if (node.accepting) "" else "Aucune nouvelle exécution ne démarre ici",
            node.accepting,
            enabled = !state.busy,
            change = actions.accept,
        )
        RowDivider(0.dp)
        SignalRow(
            "Configurer",
            listOfNotNull(
                    "${slotCapacity(node)} slots",
                    "${node.limits.cpu} CPU",
                    formatMiB(node.limits.memoryMiB.toLong()),
                    node.tags.joinToString(", ").takeIf { it.isNotEmpty() },
                )
                .joinToString(" · "),
            leading = { RowMark(CairnIcons.Tune) },
            onClick = actions.configure,
        )
        RowDivider()
        SignalRow(
            "Stockage",
            "Au moins ${formatMiB(node.storage.reserveMiB)} ou ${node.storage.reservePercent} % gardés libres",
            leading = { RowMark(CairnIcons.Layers) },
            onClick = actions.storage,
        )
        if (node.staleDisks.count > 0) {
            RowDivider()
            SignalRow(
                "Anciens disques : ${formatMiB(node.staleDisks.diskMiB)} (${node.staleDisks.count} conversation${if (node.staleDisks.count > 1) "s" else ""})",
                leading = { RowMark(CairnIcons.Trash) },
                trailing = { TextButton(onClick = actions.clean) { Text("Libérer") } },
            )
        }

        MachineAgents(node, state, actions.openAgents)

        if (node.isNative()) {
            SignalSection("Droits sur la machine")
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Note("Processus natif · GPU partagé · personnes de confiance")
                NativeNodeMode(vm, node, actions.changed)
                if (administrator)
                    TextButton(onClick = actions.reviewAgents) {
                        Text("Examiner l’accès administrateur des agents")
                    }
            }
        }

        MachineDetails(node)
    }
}

/** When a machine in contact last reported, on the server's [clock] rather than this phone's. */
internal fun lastContact(node: ExecutionNode, live: Boolean, clock: Long?): String? =
    node.lastSeen
        ?.takeIf { live && !node.local }
        ?.let { "Dernier contact ${relativeAge(it, clock ?: System.currentTimeMillis())}" }

@Composable
private fun MachineState(
    node: ExecutionNode,
    health: NodeHealth,
    live: Boolean,
    clock: Long?,
    diagnostics: List<String>,
) {
    Panel {
        FlowRow(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            NodeHealthPill(health)
            lastContact(node, live, clock)?.let { Note(it) }
        }
        HealthDetail(node, health, live)
        node.maintenance?.let {
            Note(
                if (it == "draining")
                    "Mise en pause et sauvegarde des conversations pour une mise à jour"
                else "Prête à redémarrer pour la mise à jour"
            )
        }
        node.maintenanceError?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        diagnostics.forEach {
            Text(
                "• $it",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
        }
        if (!live)
            Note(
                "Aucune mesure récente. Les valeurs d’utilisation affichées peuvent être anciennes."
            )
        CapacityMeter("Slots occupés", node.occupiedSlots, slotCapacity(node), live) {
            it.toString()
        }
        val usage = node.usage
        if (usage == null) {
            CapacityLine("Mémoire", formatMiB(node.limits.memoryMiB.toLong()))
            CapacityLine("Disque", formatMiB(node.limits.diskMiB))
            Note("Utilisation indisponible")
        } else {
            CapacityMeter(
                "Mémoire",
                usage.memoryMiB,
                node.limits.memoryMiB.toLong(),
                live,
                ::formatMiB,
            )
            CapacityMeter("Disque", usage.diskMiB, node.limits.diskMiB, live, ::formatMiB)
        }
    }
}

@Composable
private fun ReservationCard(
    reservation: ExclusiveReservation,
    busy: Boolean,
    actions: MachineActions,
) {
    val paused = reservation.pausedChatIds.size
    val s = if (paused == 1) "" else "s"
    Panel {
        Text("Réservation exclusive", style = MaterialTheme.typography.titleSmall)
        Text(exclusiveReservationState(reservation.state))
        Text(reservation.reason)
        Text("$paused conversation$s suspendue$s")
        Text(
            reservation.expiresAt?.let { "Expire le ${date(it)}" }
                ?: "Attente jusqu’au ${date(reservation.waitUntil)}"
        )
        if (reservation.renewalPending) Text("Prolongation en attente")
        if (reservation.minimumAvailableMemoryMiB > 0)
            Text("RAM disponible demandée : ${formatMiB(reservation.minimumAvailableMemoryMiB)}")
        reservation.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TextButton(onClick = { actions.openChat(reservation.ownerChatId) }) {
                Text("Ouvrir la conversation")
            }
            OutlinedButton(
                enabled = !busy && reservation.state in listOf("queued", "acquiring", "acquired"),
                onClick = { actions.release(reservation) },
            ) {
                Text("Libérer la réservation")
            }
        }
    }
}

/** Who can run here and reserve the machine, read-only: grants are set on each agent's page. */
@Composable
private fun MachineAgents(node: ExecutionNode, state: Workspace, openAgents: () -> Unit) {
    // An agent may hold the exclusive grant without being listed as a runner any more.
    val reservers =
        node.exclusiveAgents.mapNotNull { id ->
            node.agents.find { it.id == id }?.name ?: state.agents.find { it.id == id }?.name
        }
    SignalSection(
        "Agents autorisés",
        node.agents.size,
        action = "Gérer",
        onAction = openAgents,
    )
    if (node.agents.isEmpty()) Note("Aucun agent ne peut exécuter ici.")
    node.agents.forEachIndexed { index, agent ->
        if (index > 0) RowDivider()
        SignalRow(
            agent.name,
            if (agent.allNodes) "Autorisé sur toutes les machines"
            else "Autorisé sur cette machine",
            leading = { AgentAvatar(agent.name, agent.id, size = 40.dp) },
        )
    }
    Note(
        if (reservers.isEmpty()) "Aucun agent ne peut la réserver en exclusivité."
        else "Peut la réserver en exclusivité : ${reservers.joinToString(", ")}",
        Modifier.padding(top = 8.dp),
    )
}

@Composable
private fun MachineDetails(node: ExecutionNode) {
    var technical by rememberSaveable(node.id) { mutableStateOf(false) }
    SignalSection(
        "Détails techniques",
        action = if (technical) "Masquer" else "Afficher",
        onAction = { technical = !technical },
    )
    if (!technical) return
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        node.diskAccounting?.let { disk ->
            Text(
                "Capacité disque",
                Modifier.semantics { heading() },
                style = MaterialTheme.typography.titleSmall,
            )
            Note(
                "${formatBytes(disk.localBytes)} stockés localement · ${formatBytes(disk.unusedGrantedBytes)} accordés mais inutilisés"
            )
            Note("${formatBytes(disk.hostFreeBytes)} libres sur l’hôte")
            disk.deduplicatedBytes?.let {
                Note("${formatBytes(it)} dédupliqués depuis le démarrage de la machine")
            }
            disk.estimatedStarts?.let {
                Note("Démarrages estimés avant préparation (8 Gio chacun) · $it")
            }
            Note(
                "Ces mesures se recoupent. Les disques restent sur cette machine ; expiration et suppression libèrent de l’espace. Les conversations en attente passent avant un nouvel agrandissement."
            )
        }
        Note(
            "Détecté : ${node.capabilities.cpu} CPU · ${formatMiB(node.capabilities.memoryMiB)} RAM · ${formatMiB(node.capabilities.diskMiB)} disque${if (node.isNative()) "" else " · KVM ${if (node.capabilities.kvm) "disponible" else "indisponible"}"}"
        )
        if (node.systemTags.isNotEmpty())
            Note("Tags détectés : ${node.systemTags.joinToString(" · ")}")
        node.lastSeen?.let { Note("Dernier contact : ${Date(it)}") }
        node.imageDigest?.let { Note("Version : $it") }
    }
}

@Composable
private fun meterColor(fraction: Float) =
    when {
        fraction >= 0.9f -> signal.attention
        fraction >= 0.75f -> signal.warning
        else -> MaterialTheme.colorScheme.primary
    }

private fun share(used: Long, limit: Long) =
    if (limit <= 0) 0f else (used.toFloat() / limit).coerceIn(0f, 1f)

@Composable
private fun UsageMeter(label: String, used: Long, limit: Long, modifier: Modifier) {
    val fraction = share(used, limit)
    Column(modifier, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        FlowRow(
            horizontalArrangement = Arrangement.SpaceBetween,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(
                label,
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(
                "${(fraction * 100).roundToInt()} %",
                style = MaterialTheme.typography.labelMedium,
                color = meterColor(fraction),
            )
        }
        MeterBar(fraction, meterColor(fraction))
    }
}

/** An amount against its limit. Without a recent report, the bar keeps no alarming colour. */
@Composable
private fun CapacityMeter(
    label: String,
    used: Long,
    limit: Long,
    live: Boolean,
    format: (Long) -> String,
) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        CapacityLine(label, "${format(used)} sur ${format(limit)}")
        val fraction = share(used, limit)
        MeterBar(
            fraction,
            if (live) meterColor(fraction) else MaterialTheme.colorScheme.outline,
        )
    }
}

@Composable
private fun MeterBar(fraction: Float, color: androidx.compose.ui.graphics.Color) {
    Box(
        Modifier.fillMaxWidth()
            .height(5.dp)
            .clip(CircleShape)
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
    ) {
        Spacer(Modifier.fillMaxWidth(fraction).fillMaxHeight().clip(CircleShape).background(color))
    }
}

/** A machine's health: green when it takes work, amber when it waits, coral when it needs you. */
@Composable
private fun NodeHealthPill(health: NodeHealth) {
    val (container, content) =
        when (health.state) {
            NodeHealthState.READY -> signal.success.copy(alpha = 0.14f) to signal.success
            NodeHealthState.OFFLINE,
            NodeHealthState.ATTENTION -> signal.attentionSoft to signal.attention
            NodeHealthState.PAUSED,
            NodeHealthState.REVOKED ->
                MaterialTheme.colorScheme.surfaceVariant to
                    MaterialTheme.colorScheme.onSurfaceVariant
            else -> signal.warningSoft to signal.warning
        }
    Pill(health.label, container, content)
}

@Composable
private fun CapacityLine(label: String, value: String) {
    FlowRow(
        Modifier.fillMaxWidth().semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            label,
            Modifier.padding(end = 8.dp),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(value, style = MaterialTheme.typography.labelLarge)
    }
}
