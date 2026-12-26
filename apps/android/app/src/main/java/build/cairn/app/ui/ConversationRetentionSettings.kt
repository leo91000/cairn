package build.cairn.app.ui

import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.contracts.ConversationRetention
import build.cairn.contracts.GetConversationRetentionInput
import build.cairn.contracts.SetConversationRetentionInput
import build.cairn.contracts.getConversationRetention
import build.cairn.contracts.setConversationRetention
import kotlinx.coroutines.launch

@Composable
internal fun ConversationRetentionSettings(vm: CairnViewModel) {
    ConversationRetentionSettings(
        load = { vm.api.getConversationRetention(GetConversationRetentionInput()) },
        save = {
            vm.api.setConversationRetention(it).also {
                Analytics.track("installation_settings_saved", mapOf("section" to "retention"))
            }
        },
    )
}

@Composable
internal fun ConversationRetentionSettings(
    load: suspend () -> ConversationRetention,
    save: suspend (SetConversationRetentionInput) -> ConversationRetention,
) {
    var days by rememberSaveable { mutableStateOf("7") }
    var reserve by rememberSaveable { mutableStateOf("0") }
    var reserveSupported by remember { mutableStateOf(false) }
    var loaded by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var confirming by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var saved by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val valid =
        days.toIntOrNull()?.let { it in 0..36500 } == true &&
            (!reserveSupported || reserve.toIntOrNull()?.let { it in 0..65535 } == true)
    LaunchedEffect(Unit) {
        try {
            val policy = load()
            days = policy.inactivityDays.toString()
            reserve = (policy.nativeReserveGiB ?: 0).toString()
            reserveSupported = policy.nativeReserveGiB != null
            loaded = true
        } catch (e: Exception) {
            error = e.message
        }
    }
    Panel {
        Explained(
            "Nettoyage automatique des environnements",
            "Supprime les environnements de travail après ce délai sans activité, y compris pour les conversations existantes. Sur une machine native qui manque de place pour démarrer une tâche, les environnements inactifs peuvent être supprimés plus tôt. L’historique, les pièces jointes, toutes les versions des livrables et les liens partagés sont conservés. Les modifications non publiées, outils stockés dans l’environnement et autres fichiers de travail sont définitivement supprimés. Le prochain message crée un nouvel environnement et en informe l’agent. Indiquez 0 pour désactiver.\n\nLes agents actifs, messages en attente, questions ouvertes et réveils programmés sont protégés. Le délai part de la dernière activité ou de la fin du travail de l’agent. Lire une conversation ne relance pas le délai.",
        ) {
            Text(
                "Nettoyage automatique des environnements",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleLarge,
            )
        }
        Note(
            "Supprime définitivement les fichiers de travail des conversations inactives, modifications non publiées comprises. 0 = désactivé."
        )
        if (loaded) {
            Field(
                "Jours d’inactivité",
                days,
                {
                    days = it
                    saved = false
                },
                enabled = !busy,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
            )
            if (reserveSupported) {
                Field(
                    "Espace libre visé par machine native (Gio)",
                    reserve,
                    {
                        reserve = it
                        saved = false
                    },
                    enabled = !busy,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    help =
                        "Cairn essaie de garder cet espace disponible après les réservations actives. La valeur par défaut est de 64 Gio. Cairn peut faire expirer des environnements inactifs en arrière-plan. Indiquez 0 pour désactiver la réserve. Un délai d’inactivité de 0 suspend aussi la réserve.",
                )
                Note(
                    "64 Gio par défaut · 0 = désactivé. Peut faire expirer des environnements inactifs."
                )
            }
            Button(
                onClick = {
                    error = null
                    confirming = true
                },
                enabled = !busy && valid,
            ) {
                Text("Enregistrer les réglages")
            }
        } else if (error == null) LinearProgressIndicator()
        if (!confirming) error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (saved) Text("Réglages enregistrés")
    }
    if (confirming) {
        val confirmation =
            if (days.toIntOrNull() == 0) {
                "Le nettoyage automatique sera désactivé. Les fichiers de travail déjà supprimés ne peuvent pas être récupérés."
            } else {
                "Les environnements inactifs depuis $days jours seront définitivement supprimés, y compris pour les conversations existantes. Sur une machine native qui manque de place pour démarrer une tâche, les environnements inactifs peuvent être supprimés plus tôt. L’historique, les pièces jointes et les livrables sont conservés. Les modifications non publiées ne pourront pas être récupérées."
            }
        val reserveWarning =
            if (
                reserveSupported &&
                    (days.toIntOrNull() ?: 0) > 0 &&
                    (reserve.toIntOrNull() ?: 0) > 0
            ) {
                "\n\nCairn peut supprimer définitivement des environnements de travail inactifs avant un nouveau démarrage pour garder $reserve Gio disponibles par machine native."
            } else {
                ""
            }
        Confirm(
            "Enregistrer les réglages ?",
            confirmation + reserveWarning,
            busy,
            error,
            { confirming = false },
        ) {
            scope.launch {
                busy = true
                error = null
                try {
                    val gib = reserve.toIntOrNull().takeIf { reserveSupported }
                    val policy = save(SetConversationRetentionInput(days.toInt(), gib))
                    days = policy.inactivityDays.toString()
                    reserve = (policy.nativeReserveGiB ?: 0).toString()
                    reserveSupported = policy.nativeReserveGiB != null
                    confirming = false
                    saved = true
                } catch (e: Exception) {
                    error = e.message
                } finally {
                    busy = false
                }
            }
        }
    }
}
