package build.cairn.app.ui

import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.contracts.ChatPlanSettings
import build.cairn.contracts.GetChatPlanSettingsInput
import build.cairn.contracts.getChatPlanSettings
import build.cairn.contracts.saveChatPlanSettings
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun ChatPlanSettings(vm: CairnViewModel) {
    ChatPlanSettings(
        load = { vm.api.getChatPlanSettings(GetChatPlanSettingsInput()) },
        save = {
            vm.api.saveChatPlanSettings(it).also { saved ->
                Analytics.track(
                    "installation_settings_saved",
                    mapOf("section" to "plan", "enabled" to saved.enabled),
                )
            }
        },
    )
}

@Composable
internal fun ChatPlanSettings(
    load: suspend () -> ChatPlanSettings,
    save: suspend (ChatPlanSettings) -> ChatPlanSettings,
) {
    var settings by remember { mutableStateOf<ChatPlanSettings?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    suspend fun request(update: ChatPlanSettings? = null) {
        if (busy) return
        busy = true
        error = null
        try {
            settings = if (update == null) load() else save(update)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error =
                e.message
                    ?: if (update == null) "Impossible de charger les paramètres."
                    else "Impossible d’enregistrer les paramètres."
        } finally {
            busy = false
        }
    }

    LaunchedEffect(Unit) { request() }
    Panel {
        Explained(
            "Mode Plan du chat",
            "Autorise Plan dans le composeur pour cette installation. Désactivé par défaut. Avec Codex, Claude Code ou Antigravity, Plan explore et propose une approche avant votre choix de l’implémenter. Les demandes de plan déjà acceptées gardent leurs restrictions après désactivation.",
        ) {
            Text(
                "Mode Plan du chat",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleLarge,
            )
        }
        settings?.let { current ->
            Text(if (current.enabled) "Activé" else "Désactivé")
            Switch(
                modifier =
                    Modifier.semantics {
                        contentDescription = "Autoriser le mode Plan dans le chat"
                    },
                checked = current.enabled,
                enabled = !busy,
                onCheckedChange = { enabled ->
                    scope.launch { request(current.copy(enabled = enabled)) }
                },
            )
        }
        if (busy) LinearProgressIndicator()
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            OutlinedButton(enabled = !busy, onClick = { scope.launch { request() } }) {
                Text("Recharger les paramètres du mode Plan")
            }
        }
    }
}
