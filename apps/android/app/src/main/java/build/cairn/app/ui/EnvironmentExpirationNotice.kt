package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

@Composable
internal fun EnvironmentExpirationNotice(error: String?) {
    Column(Modifier.padding(horizontal = 20.dp, vertical = 8.dp)) {
        Text(
            "Environnement expiré. Votre prochain message en crée un nouveau. L’historique est conservé, mais les modifications non poussées sont perdues.",
            style = MaterialTheme.typography.bodyMedium,
        )
        error?.let {
            Text("Le nettoyage réessaiera : $it", color = MaterialTheme.colorScheme.error)
        }
    }
}
