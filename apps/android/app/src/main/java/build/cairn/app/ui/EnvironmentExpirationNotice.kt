package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import build.cairn.contracts.ChatEnvironmentKeep

@Composable
internal fun EnvironmentExpirationRow(expiration: EnvironmentExpiration) {
    ConversationDivider(
        title = "Environnement expiré",
        detail =
            if (expiration.current)
                "Reprise au prochain message avec l’historique. Modifications non poussées perdues."
            else "",
        icon = CairnIcons.Hourglass,
        tag = "environment-expiration",
    )
}

@Composable
internal fun EnvironmentCleanupError(error: String) {
    Text(
        "Le nettoyage réessaiera : $error",
        modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
        color = MaterialTheme.colorScheme.error,
    )
}

/**
 * The agent asked to keep its running environment (ADR-0089). Ending the keep stops its running
 * containers and processes, unless a job runs or a pending wait needs them.
 */
@Composable
internal fun EnvironmentKeepNotice(
    keep: ChatEnvironmentKeep,
    onEnd: (() -> Unit)?,
    enabled: Boolean = true,
) {
    Row(
        Modifier.fillMaxWidth()
            .padding(horizontal = 20.dp, vertical = 8.dp)
            .testTag("environment-keep"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                "Environnement maintenu jusqu’à ${upcomingStamp(keep.until)}",
                style = MaterialTheme.typography.titleSmall,
            )
            Text(
                keep.reason,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (onEnd != null) TextButton(onEnd, enabled = enabled) { Text("Arrêter le maintien") }
    }
}
