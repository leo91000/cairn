package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import build.cairn.app.data.CairnApi
import build.cairn.app.data.LiveElement
import build.cairn.app.data.VisualFrame
import build.cairn.app.data.segment
import java.util.Base64
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.HttpUrl.Companion.toHttpUrl

@Serializable
private data class LiveSession(
    val id: String,
    val title: String,
    val kind: String,
    val remaining: Int,
    val ready: Boolean,
    val controlled: Boolean,
    val shared: Boolean,
)

@Serializable
private data class LiveReply(
    val sessions: List<LiveSession> = emptyList(),
    val disabled: Boolean = false,
    val url: String? = null,
    val jpeg: String? = null,
    val elements: List<LiveElement> = emptyList(),
    val reference: String? = null,
)

@Composable
internal fun LiveSessions(
    api: () -> CairnApi,
    chatId: String,
    capture: ((VisualFrame) -> Unit)? = null,
    close: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val uriHandler = LocalUriHandler.current
    var sessions by remember(chatId) { mutableStateOf<List<LiveSession>>(emptyList()) }
    var busy by remember { mutableStateOf(false) }
    var disabled by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf(false) }
    var share by remember { mutableStateOf<String?>(null) }
    var link by remember { mutableStateOf<String?>(null) }

    suspend fun call(action: String, id: String? = null, viewport: String? = null): LiveReply {
        val body = buildJsonObject {
            put("chatId", chatId)
            put("action", action)
            if (id != null) put("id", id)
            if (viewport != null)
                put(
                    "event",
                    buildJsonObject {
                        put("action", "viewport")
                        put("size", viewport)
                    },
                )
        }
        return api().send("POST", "/chats/${segment(chatId)}/live", body)
    }

    fun runAction(action: String, id: String? = null, viewport: String? = null) {
        if (busy) return
        busy = true
        failure = false
        share = null
        link = null
        scope.launch {
            try {
                if (action != "list") {
                    val result = call(action, id, viewport)
                    if (action == "frame" || action == "input") {
                        val frame =
                            withContext(Dispatchers.IO) {
                                decodeFrame(
                                    Base64.getDecoder().decode(requireNotNull(result.jpeg)),
                                    result.elements,
                                    result.reference,
                                )
                            }
                        capture?.invoke(frame)
                        close()
                        return@launch
                    }
                    if (action == "open" || action == "share") {
                        val url = requireNotNull(result.url)
                        val destination = url.toHttpUrl()
                        require(destination.isHttps && destination.host.startsWith("$id."))
                        if (action == "open") {
                            uriHandler.openUri(url)
                            return@launch
                        }
                        link = url
                    }
                }
                val result = call("list")
                sessions = result.sessions
                disabled = result.disabled
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                failure = true
            } finally {
                busy = false
            }
        }
    }

    LaunchedEffect(chatId) { runAction("list") }
    AlertDialog(
        onDismissRequest = close,
        title = { Text("Sessions Live") },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                when {
                    failure ->
                        Text(
                            "Session indisponible. Actualisez la liste.",
                            color = MaterialTheme.colorScheme.error,
                        )
                    disabled ->
                        Text(
                            "Live est indisponible sur ce Beacon. Son administrateur peut l’activer."
                        )
                    busy -> LinearProgressIndicator()
                    sessions.isEmpty() ->
                        Text(
                            "Demandez à l’agent de lancer un aperçu web, un navigateur privé, un navigateur de test ou un émulateur Android."
                        )
                }
                sessions.forEach { session ->
                    val id = session.id
                    val kind = session.kind
                    val minutes = (session.remaining + 59) / 60
                    HorizontalDivider()
                    Text(
                        session.title,
                        style = MaterialTheme.typography.titleMedium,
                    )
                    val status =
                        when {
                            !session.ready -> "Connexion…"
                            session.controlled -> "En cours de contrôle"
                            else -> "Disponible"
                        }
                    val label =
                        when (kind) {
                            "browser" -> "Navigateur privé sur Beacon"
                            "nodeBrowser" -> "Navigateur de test sur la machine"
                            "web" -> "Aperçu web"
                            "android" -> "Émulateur Android"
                            else -> kind
                        }
                    Text("$label · $status · $minutes min")
                    Row {
                        Button(
                            { runAction("open", id) },
                            enabled = session.ready && !session.controlled && !busy,
                        ) {
                            Text("Ouvrir")
                        }
                        TextButton({ runAction("stop", id) }, enabled = !busy) { Text("Arrêter") }
                    }
                    if (capture != null && kind != "web") {
                        val enabled = session.ready && !session.controlled && !busy
                        OutlinedButton({ runAction("frame", id) }, enabled = enabled) {
                            Text("Capturer et annoter")
                        }
                        if (kind == "browser" || kind == "nodeBrowser") {
                            Text(
                                "Redimensionner le navigateur Live et capturer",
                                style = MaterialTheme.typography.labelLarge,
                            )
                            listOf(
                                    "phone" to "Téléphone",
                                    "tablet" to "Tablette",
                                    "desktop" to "Ordinateur",
                                )
                                .forEach { (size, label) ->
                                    TextButton(
                                        { runAction("input", id, size) },
                                        enabled = enabled,
                                    ) {
                                        Text(label)
                                    }
                                }
                        }
                    }
                    if (kind == "web") {
                        if (share == id) {
                            Text(
                                "Toute personne disposant du lien pourra utiliser et modifier l’application pendant cinq minutes."
                            )
                            TextButton({ runAction("share", id) }, enabled = !busy) {
                                Text("Créer un lien à usage unique")
                            }
                        } else {
                            TextButton({ share = id }, enabled = session.ready && !busy) {
                                Text("Partager")
                            }
                        }
                        if (session.shared)
                            TextButton({ runAction("revoke", id) }, enabled = !busy) {
                                Text("Révoquer les accès")
                            }
                    }
                }
                link?.let {
                    OutlinedTextField(
                        it,
                        {},
                        readOnly = true,
                        label = { Text("Lien valable 5 min") },
                    )
                }
                if (sessions.isNotEmpty())
                    Note(
                        "Accès de 5 min. Fermer pendant le contrôle termine la session. Connectez-vous seulement dans le navigateur privé : la machine voit les autres.",
                        about = "Sessions Live",
                        help =
                            "Accès de cinq minutes. Rouvrez une session depuis cette liste pour vous reconnecter. Fermer pendant le contrôle termine la session.\n\nConnectez-vous dans le navigateur privé. La machine voit le navigateur de test, l’aperçu web et l’émulateur.",
                    )
            }
        },
        confirmButton = { TextButton(close) { Text("Fermer") } },
        dismissButton = {
            TextButton({ runAction("list") }, enabled = !busy) { Text("Actualiser") }
        },
    )
}
