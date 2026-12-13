package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.segment
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

@Composable
internal fun LiveSessions(vm: CairnViewModel, chatId: String, close: () -> Unit) {
    val scope = rememberCoroutineScope()
    val uriHandler = LocalUriHandler.current
    var sessions by remember(chatId) { mutableStateOf<List<JsonElement>>(emptyList()) }
    var busy by remember { mutableStateOf(false) }
    var disabled by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf(false) }
    var share by remember { mutableStateOf<String?>(null) }
    var link by remember { mutableStateOf<String?>(null) }

    suspend fun call(action: String, id: String? = null): JsonObject {
        val body = buildJsonObject {
            put("chatId", chatId)
            put("action", action)
            if (id != null) put("id", id)
        }
        val response = vm.api.request("POST", "/chats/${segment(chatId)}/live", body)
        return Json.parseToJsonElement(response).jsonObject
    }

    fun runAction(action: String, id: String? = null) {
        if (busy) return
        busy = true
        failure = false
        share = null
        link = null
        scope.launch {
            try {
                if (action != "list") {
                    val result = call(action, id)
                    if (action == "open" || action == "share") {
                        val url = result.getValue("url").jsonPrimitive.content
                        require(url.startsWith("https://$id."))
                        if (action == "open") {
                            uriHandler.openUri(url)
                            return@launch
                        }
                        link = url
                    }
                }
                val result = call("list")
                sessions = result.getValue("sessions").jsonArray
                disabled = result["disabled"]?.jsonPrimitive?.boolean == true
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
                sessions.forEach { item ->
                    val session = item.jsonObject
                    val id = session.getValue("id").jsonPrimitive.content
                    val kind = session.getValue("kind").jsonPrimitive.content
                    val ready = session.getValue("ready").jsonPrimitive.boolean
                    val controlled = session.getValue("controlled").jsonPrimitive.boolean
                    val minutes = (session.getValue("remaining").jsonPrimitive.int + 59) / 60
                    HorizontalDivider()
                    Text(
                        session.getValue("title").jsonPrimitive.content,
                        style = MaterialTheme.typography.titleMedium,
                    )
                    val status =
                        when {
                            !ready -> "Connexion…"
                            controlled -> "En cours de contrôle"
                            else -> "Disponible"
                        }
                    val label =
                        when (kind) {
                            "browser" -> "Navigateur privé sur Beacon"
                            "nodeBrowser" -> "Navigateur de test sur le nœud"
                            "web" -> "Aperçu web"
                            "android" -> "Émulateur Android"
                            else -> kind
                        }
                    Text("$label · $status · $minutes min")
                    Row {
                        Button({ runAction("open", id) }, enabled = ready && !controlled && !busy) {
                            Text("Ouvrir")
                        }
                        TextButton({ runAction("stop", id) }, enabled = !busy) { Text("Arrêter") }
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
                            TextButton({ share = id }, enabled = ready && !busy) {
                                Text("Partager")
                            }
                        }
                        if (session.getValue("shared").jsonPrimitive.boolean)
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
                    Text(
                        "Accès de cinq minutes. Fermer pendant le contrôle termine la session. Connectez-vous dans le navigateur privé. Le nœud voit le navigateur de test, l’aperçu web et l’émulateur.",
                        style = MaterialTheme.typography.bodySmall,
                    )
            }
        },
        confirmButton = { TextButton(close) { Text("Fermer") } },
        dismissButton = {
            TextButton({ runAction("list") }, enabled = !busy) { Text("Actualiser") }
        },
    )
}
