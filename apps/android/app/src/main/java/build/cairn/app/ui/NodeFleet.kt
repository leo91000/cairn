package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlin.math.roundToInt

@Composable
internal fun FleetOverview(summary: FleetSummary) {
    SignalCard(Modifier.fillMaxWidth()) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val stacked = maxWidth.value / LocalDensity.current.fontScale < 280
            FlowRow(
                Modifier.fillMaxWidth(),
                maxItemsInEachRow = if (stacked) 1 else 3,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                FleetMetric(
                    CairnIcons.Server,
                    "Connectées",
                    "${summary.connected} / ${summary.machines}",
                    stacked,
                    Modifier.weight(1f),
                )
                FleetMetric(
                    CairnIcons.Layers,
                    "Slots utilisés",
                    "${summary.usedSlots} / ${summary.totalSlots}",
                    stacked,
                    Modifier.weight(1f),
                )
                FleetMetric(
                    CairnIcons.CircleAlert,
                    "À vérifier",
                    summary.attention.toString(),
                    stacked,
                    Modifier.weight(1f),
                    if (summary.attention > 0) signal.attention
                    else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun FleetMetric(
    icon: ImageVector,
    label: String,
    value: String,
    stacked: Boolean,
    modifier: Modifier,
    tint: Color = MaterialTheme.colorScheme.primary,
) {
    FlowRow(
        modifier.semantics(mergeDescendants = true) {},
        maxItemsInEachRow = if (stacked) 3 else 1,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(icon, null, Modifier.align(Alignment.CenterVertically).size(18.dp), tint)
        Text(value, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
        Text(
            label,
            Modifier.align(Alignment.CenterVertically),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
internal fun MachineCard(
    node: ExecutionNode,
    health: NodeHealth,
    live: Boolean,
    details: @Composable ColumnScope.() -> Unit,
) {
    var expanded by remember(node.id, node.revoked) { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    val native = node.capabilities.backend == NATIVE_BACKEND
    val admin =
        native && (node.nativeModeObserved?.mode ?: node.nativeModeRequest?.mode) == "administrator"

    val runtime =
        when {
            admin -> "Natif · admin"
            native -> "Natif"
            else -> "VM Firecracker"
        }

    val alert = health.state == NodeHealthState.OFFLINE || health.state == NodeHealthState.ATTENTION
    val toggle =
        if (node.revoked) Modifier
        else
            Modifier.clickable(
                    role = Role.Button,
                    onClickLabel = if (expanded) "Masquer les détails" else "Voir les détails",
                ) {
                    expanded = !expanded
                }
                .semantics { stateDescription = if (expanded) "Dépliée" else "Repliée" }

    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(0.dp)) {
        Column(
            Modifier.fillMaxWidth().then(toggle).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val stacked = maxWidth.value / LocalDensity.current.fontScale < 240
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    if (stacked) NodeHealthPill(health)
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Column(
                            Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Text(
                                node.name,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.Bold,
                            )
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(5.dp),
                            ) {
                                val tint = if (admin) signal.warning else colors.onSurfaceVariant
                                Icon(
                                    if (native) CairnIcons.Terminal else CairnIcons.Server,
                                    null,
                                    Modifier.size(15.dp),
                                    tint,
                                )
                                Text(
                                    if (node.local) "Runner du master · $runtime" else runtime,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = tint,
                                )
                            }
                        }
                        if (!stacked) NodeHealthPill(health)
                        if (!node.revoked)
                            Icon(
                                if (expanded) CairnIcons.Up else CairnIcons.Down,
                                null,
                                Modifier.size(18.dp),
                                colors.onSurfaceVariant,
                            )
                    }
                }
            }

            if (node.revoked) {
                Text(
                    "Cette machine n’a plus accès. Réinscrivez-la avec un nouveau code pour la reconnecter.",
                    style = MaterialTheme.typography.bodyMedium,
                )
                return@Column
            }

            Text(
                health.detail,
                style = MaterialTheme.typography.bodyMedium.copy(lineBreak = LineBreak.Heading),
                color = if (alert) signal.attention else colors.onSurface,
            )
            if (
                live &&
                    health.state != NodeHealthState.READY &&
                    (health.state != NodeHealthState.FULL ||
                        node.occupiedSlots != slotCapacity(node))
            ) {
                Text(
                    "${freeSlots(node)} slots libres sur ${slotCapacity(node)} · ${node.occupiedSlots} occupés",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant,
                )
            }

            if (live)
                node.usage?.let { usage ->
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        UsageMeter(
                            "RAM",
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

            if (node.agents.isNotEmpty()) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    node.agents.take(3).forEach { AgentAvatar(it.name, it.id, size = 22.dp) }
                    Text(
                        if (node.agents.size == 1) "1 agent autorisé"
                        else "${node.agents.size} agents autorisés",
                        Modifier.padding(start = 4.dp),
                        style = MaterialTheme.typography.bodySmall,
                        color = colors.onSurfaceVariant,
                    )
                }
            }
        }

        if (expanded) {
            HorizontalDivider()
            Column(
                Modifier.fillMaxWidth().padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (native)
                    Text(
                        "Processus natif · GPU partagé · personnes de confiance",
                        style = MaterialTheme.typography.bodySmall,
                    )
                details()
            }
        }
    }
}

@Composable
private fun UsageMeter(label: String, used: Long, limit: Long, modifier: Modifier) {
    val fraction = (used.toFloat() / limit).coerceIn(0f, 1f)
    val color =
        when {
            fraction >= 0.9f -> signal.attention
            fraction >= 0.75f -> signal.warning
            else -> MaterialTheme.colorScheme.primary
        }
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
                color = color,
            )
        }
        Box(
            Modifier.fillMaxWidth()
                .height(5.dp)
                .clip(CircleShape)
                .background(MaterialTheme.colorScheme.surfaceContainerHigh)
        ) {
            Spacer(
                Modifier.fillMaxWidth(fraction).fillMaxHeight().clip(CircleShape).background(color)
            )
        }
    }
}

/** A node's health: green when it takes work, amber when it waits, coral when it needs you. */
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
internal fun CapacityLine(label: String, value: String) {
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
