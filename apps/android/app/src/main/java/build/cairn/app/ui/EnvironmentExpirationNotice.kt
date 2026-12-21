package build.cairn.app.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

@Composable
internal fun EnvironmentExpirationRow(expiration: EnvironmentExpiration) {
    ConversationDivider(
        title = "Environnement expiré",
        detail =
            if (expiration == EnvironmentExpiration.CURRENT)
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
