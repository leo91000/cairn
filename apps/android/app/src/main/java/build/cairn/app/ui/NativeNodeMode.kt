package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.NativeModeChangeOutput
import build.cairn.contracts.NativeModePreview
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

internal const val NATIVE_ADMIN_WARNING =
    "Natif administrateur donne à toutes les conversations admises sudo sans mot de passe sur l’hôte réel. Root peut lire les fichiers et identifiants locaux, modifier Cairn, les services et processus, et contourner les budgets, baux et annulations coopératifs. Les droits Cairn distants restent inchangés. Le retour en protégé arrête les exécutions gérées et restreint les nouvelles ; il ne nettoie ni ne restaure la machine et ne crée pas une nouvelle frontière de confiance. Root peut déjouer son superviseur : l’arrêt confirmé reste coopératif."

internal const val WINDOWS_ADMIN_WARNING =
    "Natif administrateur exécute toutes les conversations admises avec les droits administrateur sur l’ordinateur Windows réel. Un administrateur peut lire les fichiers et identifiants locaux, modifier Cairn, les services et processus, et contourner les budgets, baux et annulations coopératifs. Les droits Cairn distants restent inchangés. Windows n’a pas de mode protégé : désactivez l’exécution native pour arrêter les nouvelles conversations. Cela ne nettoie ni ne restaure l’ordinateur. Un administrateur peut déjouer le superviseur de Cairn : l’arrêt confirmé reste coopératif."

internal const val MACOS_ADMIN_WARNING =
    "Natif administrateur exécute toutes les conversations admises avec tous les droits du compte qui a installé Cairn sur le Mac réel. Elles peuvent lire ses fichiers et identifiants, modifier Cairn et ses processus, et contourner les budgets, baux et annulations coopératifs. Elles deviennent root si ce compte utilise sudo sans mot de passe. Les droits Cairn distants restent inchangés. macOS n’a pas de mode protégé : désactivez l’exécution native pour arrêter les nouvelles conversations. Cela ne nettoie ni ne restaure le Mac. L’arrêt confirmé reste coopératif."

internal fun adminWarning(node: ExecutionNode) =
    when {
        node.windows -> WINDOWS_ADMIN_WARNING
        node.mac -> MACOS_ADMIN_WARNING
        else -> NATIVE_ADMIN_WARNING
    }

@Composable
internal fun NativeNodeMode(vm: CairnViewModel, node: ExecutionNode, changed: suspend () -> Unit) {
    var review by remember(node.id) { mutableStateOf<NativeModePreview?>(null) }
    var busy by remember(node.id) { mutableStateOf(false) }
    var error by remember(node.id) { mutableStateOf<String?>(null) }
    val transitioning = node.nativeModeStatus == "pending" || node.nativeModeStatus == "failed"
    val confirmed = !transitioning && node.nativeModeObserved?.status == "applied"
    val target =
        if (node.administratorOnly) "administrator"
        else
            node.nativeModeProposal?.mode
                ?: if (node.nativeModeStatus == "failed" || node.nativeModeStatus == "pending")
                    node.nativeModeRequest?.mode ?: "protected"
                else if (node.nativeModeRequest?.mode == "administrator") "protected"
                else "administrator"
    fun preview(mode: String = target) {
        busy = true
        error = null
        vm.perform {
            try {
                val result: NativeModeChangeOutput =
                    api.send(
                        "POST",
                        "/nodes/${node.id}/native-mode",
                        buildJsonObject { put("mode", mode) },
                    )
                val prepared = result as? NativeModeChangeOutput.A ?: error("Aucun aperçu reçu")
                review =
                    NativeModePreview(previewId = prepared.previewId, preview = prepared.preview)
            } catch (e: Exception) {
                error = e.message
            } finally {
                busy = false
            }
        }
    }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            if (node.nativeModeObserved != null) nativeModeLabel(node.nativeModeObserved.mode)
            else "Mode effectif non confirmé",
            style = MaterialTheme.typography.titleSmall,
        )
        if (
            node.nativeModeStatus in listOf("pending", "failed") ||
                node.nativeModeObserved?.status != "applied"
        )
            Text(
                if (node.nativeModeObserved == null)
                    "Privilèges actuels non confirmés. Les nouveaux placements sont bloqués."
                else
                    "Dernier mode confirmé ci-dessus ; privilèges actuels non confirmés, nouveaux placements bloqués."
            )
        if (node.nativeModeStatus == "pending")
            Text(
                "Basculement en cours. Les nouveaux placements attendent la confirmation de l’arrêt et du mode."
            )
        if (node.nativeModeStatus == "failed" || node.nativeModeObserved?.status == "failed")
            Text(
                "Échec : nouveaux placements bloqués. ${node.nativeModeObserved?.error.orEmpty()}",
                color = MaterialTheme.colorScheme.error,
            )
        if (node.nativeModeProposal != null)
            Text("Un agent demande ${nativeModeLabel(target)}. Le propriétaire doit confirmer.")
        if (node.administratorOnly && confirmed)
            Text(
                "${if (node.mac) "macOS" else "Windows"} n’a pas de mode protégé. Désactivez l’exécution native sur cette machine pour arrêter les nouvelles conversations."
            )
        else
            TextButton(
                onClick = { preview() },
                enabled = !busy && !node.revoked && node.nativeModeStatus != "pending",
            ) {
                Text(
                    if (node.nativeModeProposal != null) "Examiner la demande"
                    else if (node.administratorOnly) "Autoriser l’accès administrateur"
                    else if (node.nativeModeStatus == "failed") "Réessayer le basculement"
                    else "Passer en ${nativeModeLabel(target)}"
                )
            }
        if (
            !node.administratorOnly &&
                node.nativeModeStatus == "failed" &&
                node.nativeModeRequest?.mode == "administrator"
        )
            TextButton(onClick = { preview("protected") }, enabled = !busy) {
                Text("Revenir en Natif protégé")
            }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
    review?.let { impact ->
        DetailSheet(
            "${node.name} : ${nativeModeLabel(impact.preview.mode)} ?",
            { if (!busy) review = null },
        ) {
            Text(adminWarning(node))
            Text(
                "Toutes les exécutions gérées et leurs processus descendants seront arrêtés avant la relance. Les fichiers et l’historique restent conservés. Les messages concurrents, reprises, délégations et tâches planifiées attendent le mode confirmé et les autorisations actuelles."
            )
            Text(
                "Personnes de confiance : ${impact.preview.trustedPeople.map { it.email ?: it.id }.ifEmpty { impact.preview.trustedAccounts }.joinToString(", ")}"
            )
            Text("Agents qui recevront cet accès", style = MaterialTheme.typography.titleSmall)
            impact.preview.agents.forEach { Text(it.name) }
            Text(
                "Conversations concernées (${impact.preview.conversations.size})",
                style = MaterialTheme.typography.titleSmall,
            )
            impact.preview.conversations.forEach { Text("${it.name ?: it.id} · ${it.status}") }
            Text(
                "Règles qui peuvent démarrer des conversations",
                style = MaterialTheme.typography.titleSmall,
            )
            impact.preview.tasks.distinctBy { it.id }.forEach { Text(it.name) }
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Button(
                onClick = {
                    busy = true
                    error = null
                    vm.perform {
                        try {
                            api.request(
                                "POST",
                                "/nodes/${node.id}/native-mode",
                                buildJsonObject {
                                    put("mode", impact.preview.mode)
                                    put("previewId", impact.previewId)
                                    put("confirm", true)
                                },
                            )
                            review = null
                            changed()
                        } catch (e: Exception) {
                            error = e.message
                        } finally {
                            busy = false
                        }
                    }
                },
                enabled = !busy,
                colors =
                    ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
            ) {
                Text("Confirmer l’accès et relancer les exécutions")
            }
        }
    }
}
