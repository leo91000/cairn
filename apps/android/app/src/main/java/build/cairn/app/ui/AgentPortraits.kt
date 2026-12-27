package build.cairn.app.ui

import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.AgentInput
import build.cairn.contracts.ListAgentsInput
import build.cairn.contracts.generateAgentAvatar
import build.cairn.contracts.getAgentAvatarConfiguration
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

internal class PortraitLoader(private val api: CairnApi) {
    private val cache = LruCache<String, ImageBitmap>(48)
    private val lock = Mutex()

    suspend fun load(agent: Agent): ImageBitmap? = lock.withLock {
        val avatar = agent.avatar ?: return@withLock null
        val url = avatar.url ?: return@withLock null
        cache.get(url)?.let {
            return@withLock it
        }
        val bytes = api.agentPortrait(agent.id, avatar.revision)
        withContext(Dispatchers.Default) {
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
            }
            ?.also { cache.put(url, it) }
    }
}

internal data class PortraitContext(val agents: List<Agent>, val loader: PortraitLoader)

internal val LocalAgentPortraits = staticCompositionLocalOf<PortraitContext?> { null }

@Composable
internal fun rememberAgentPortraits(vm: CairnViewModel, state: Workspace): PortraitContext {
    val loader = remember(vm.api) { PortraitLoader(vm.api) }
    val pending = state.agents.any { it.avatar?.status == "generating" }
    LaunchedEffect(vm.api, pending) {
        while (pending) {
            delay(2000)
            try {
                vm.refreshAgentPortraits()
            } catch (e: Exception) {
                if (e is CancellationException) throw e
            }
        }
    }
    return remember(state.agents, loader) { PortraitContext(state.agents, loader) }
}

@Composable
internal fun AgentPortraitImage(id: String, fallback: @Composable () -> Unit) {
    val context = LocalAgentPortraits.current
    val agent = context?.agents?.find { it.id == id }
    val bitmap by
        produceState<ImageBitmap?>(null, context?.loader, agent?.avatar?.url) {
            value = null
            if (agent?.avatar?.url != null) {
                try {
                    value = context.loader.load(agent)
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                }
            }
        }
    val image = bitmap
    if (image == null) fallback()
    else Image(image, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
}

@Composable
internal fun AgentPortraitEditor(vm: CairnViewModel, state: Workspace, initial: Agent) {
    val agent = state.agents.find { it.id == initial.id } ?: initial
    var configured by remember { mutableStateOf(false) }
    val context = LocalContext.current
    LaunchedEffect(vm.api) {
        try {
            configured = vm.api.getAgentAvatarConfiguration(ListAgentsInput()).configured
        } catch (e: Exception) {
            if (e is CancellationException) throw e
        }
    }
    val upload =
        rememberLauncherForActivityResult(ActivityResultContracts.GetContent()) { uri ->
            if (uri != null)
                vm.perform {
                    val bytes =
                        withContext(Dispatchers.IO) {
                            context.contentResolver.openInputStream(uri)?.use {
                                readPortraitBytes(it, 5 * 1024 * 1024)
                            } ?: error("Cette image n’est pas accessible.")
                        }
                    require(bytes.size <= 5 * 1024 * 1024) {
                        "Choisissez une image de moins de 5 Mo."
                    }
                    api.uploadAgentPortrait(agent.id, bytes)
                    refreshAgentPortraits()
                }
        }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        val help =
            listOfNotNull(
                    if (configured) "La génération utilise le quota de votre abonnement Codex."
                    else
                        "Connectez et activez un compte Codex dans Connexions pour générer des portraits.",
                    "Un portrait illustré sera créé après l’enregistrement."
                        .takeIf { configured && agent.id.isBlank() },
                    "Import : PNG, JPEG ou WebP · 5 Mo maximum. L’image est recadrée en carré. Le portrait est enregistré immédiatement."
                        .takeIf { agent.id.isNotBlank() },
                )
                .joinToString("\n\n")
        Explained("Portrait", help) {
            Text(
                "Portrait",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleMedium,
            )
        }
        AgentAvatar(agent.name, agent.id, 64.dp)
        Text(
            if (configured) "Utilise votre quota Codex." else "Compte Codex requis pour générer.",
            style = MaterialTheme.typography.bodySmall,
        )
        if (agent.id.isBlank()) {
            if (!configured) Text("Enregistrez l’agent pour importer un portrait.")
        } else {
            if (agent.avatar?.status == "generating")
                Text("Création du portrait… Vous pouvez continuer à travailler.")
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (configured)
                    OutlinedButton(
                        enabled = !state.busy && agent.avatar?.status != "generating",
                        onClick = {
                            vm.perform {
                                api.generateAgentAvatar(AgentInput(agent.id))
                                refreshAgentPortraits()
                            }
                        },
                    ) {
                        Text(if (agent.avatar?.url == null) "Générer" else "Régénérer")
                    }
                OutlinedButton(enabled = !state.busy, onClick = { upload.launch("image/*") }) {
                    Text("Importer")
                }
            }
            Text(
                "PNG, JPEG, WebP · 5 Mo max. Enregistré immédiatement.",
                style = MaterialTheme.typography.bodySmall,
            )
            if (agent.avatar?.status == "failed")
                Text(
                    "Le portrait n’a pas pu être généré. Réessayez ou importez une image.",
                    color = MaterialTheme.colorScheme.error,
                )
        }
    }
}
