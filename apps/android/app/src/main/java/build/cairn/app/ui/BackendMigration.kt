package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

@Serializable private data class MigrationNode(val id: String, val name: String)

@Serializable
private data class BackendMigrationState(
    val required: Boolean = false,
    val optional: Boolean = false,
    val fromBackend: String = "firecracker",
    val toBackend: String = "firecracker",
    val nodes: List<MigrationNode> = emptyList(),
    val pending: Boolean = false,
    val environmentExpired: Boolean = false,
    val reason: String? = null,
)

@Composable
fun BackendMigration(vm: CairnViewModel, chatId: String, onCompleted: () -> Unit = {}) {
    var state by remember(chatId) { mutableStateOf<BackendMigrationState?>(null) }
    var destination by remember(chatId) { mutableStateOf("") }
    var confirm by remember(chatId) { mutableStateOf(false) }
    var busy by remember(chatId) { mutableStateOf(false) }
    var completed by remember(chatId) { mutableStateOf(false) }
    var error by remember(chatId) { mutableStateOf<String?>(null) }
    var reload by remember(chatId) { mutableIntStateOf(0) }

    suspend fun load() {
        try {
            val value: BackendMigrationState =
                vm.api.get("/nodes/placement/$chatId/backend-migration")
            if (
                state?.pending == true &&
                    !value.pending &&
                    value.fromBackend == state?.toBackend &&
                    value.fromBackend != state?.fromBackend
            ) {
                completed = true
                onCompleted()
            }
            state = value
            if (value.nodes.none { it.id == destination })
                destination = value.nodes.firstOrNull()?.id.orEmpty()
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = e.message ?: "Impossible de charger les options de migration."
        }
    }
    LaunchedEffect(chatId, reload) { load() }
    LaunchedEffect(chatId, state?.pending) {
        while (state?.pending == true) {
            delay(1500)
            load()
        }
    }
    val value = state
    if (value == null) {
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            OutlinedButton(
                onClick = {
                    error = null
                    reload++
                }
            ) {
                Text("Recharger les options de migration")
            }
        }
        return
    }
    if (!value.required && !value.optional && !value.pending && !completed) return
    val target = if (value.toBackend == "native") "l’exécution native" else "une VM Firecracker"
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        HorizontalDivider()
        Explained(
            "Changer le mode d’exécution",
            when {
                completed || value.pending -> null
                value.environmentExpired ->
                    "L’environnement précédent a expiré. Confirmez $target pour continuer dans le même fil avec un environnement vide. L’historique, les pièces jointes et les livrables sont conservés."
                value.optional ->
                    "Vous pouvez choisir explicitement $target pour cette conversation. Son environnement actuel est conservé jusqu’à votre confirmation."
                else ->
                    "L’agent utilise maintenant $target. Changez cette conversation pour continuer avec son historique dans un environnement vide."
            },
        ) {
            Text(
                "Changer le mode d’exécution",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleSmall,
            )
        }
        when {
            completed -> Text("Mode d’exécution changé. Vous pouvez continuer dans ce fil.")
            value.pending ->
                Text(
                    if (value.environmentExpired)
                        "Migration vers $target. Le prochain message crée un environnement vide. L’historique et les livrables restent disponibles."
                    else
                        "Migration vers $target. L’environnement précédent a expiré. Le prochain environnement attend sa destination. Vous pouvez quitter cet écran."
                )
            else -> {
                Text(
                    if (value.environmentExpired)
                        "Environnement expiré. Confirmez $target pour continuer dans un environnement vide."
                    else if (value.optional) "Passage à $target facultatif."
                    else
                        "L’agent utilise maintenant $target. Changez pour continuer dans un environnement vide."
                )
                if (value.reason != null) Text(value.reason)
                else if (value.nodes.isEmpty())
                    Text(
                        "Autorisez une machine de destination sur la page de l’agent avant de migrer."
                    )
                else {
                    Choice(
                        "Destination de migration",
                        destination,
                        value.nodes.map { it.id to it.name },
                    ) {
                        destination = it
                    }
                    OutlinedButton(
                        enabled = !busy && destination.isNotEmpty(),
                        onClick = { confirm = true },
                    ) {
                        Text("Migrer cette conversation…")
                    }
                }
            }
        }
        if (completed && value.optional)
            OutlinedButton(onClick = { completed = false }) {
                Text("Changer encore l’environnement")
            }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
    if (confirm)
        Confirm(
            title = "Migrer cette conversation ?",
            description =
                if (value.environmentExpired)
                    "L’environnement précédent a expiré. Confirmez $target pour un environnement vide. L’historique, les pièces jointes et les artefacts sont conservés. La première admission attend la capacité sur la machine choisie tant qu’elle reste autorisée."
                else
                    "Les fichiers de travail de cette conversation seront perdus. L’historique, les pièces jointes et les artefacts sont conservés. Le tour en cours s’arrête et les questions ouvertes sont closes. Le prochain environnement démarre sur la machine choisie avec une nouvelle session et l’historique. Il y attend la capacité tant qu’elle reste autorisée. L’attente d’un tour déjà terminé peut reprendre sur la destination. Si un tour s’arrête avec une attente en cours, Cairn conserve l’attente, les résultats enregistrés et les messages en file jusqu’à votre prochain message.",
            busy = busy,
            error = error,
            dismiss = { confirm = false },
        ) {
            if (vm.state.value.busy) {
                error = "Une autre action est en cours. Réessayez dans un instant."
                return@Confirm
            }
            vm.perform {
                busy = true
                error = null
                try {
                    api.request(
                        "POST",
                        "/nodes/placement/$chatId/backend-migration",
                        buildJsonObject {
                            put("nodeId", destination)
                            put("backend", value.toBackend)
                            put("confirm", true)
                            if (!value.environmentExpired) put("discardWorkingFiles", true)
                        },
                    )
                    state = value.copy(pending = true)
                    confirm = false
                    load()
                } catch (e: Exception) {
                    error = e.message
                } finally {
                    busy = false
                }
            }
        }
}
