package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject

/** Separate from questionnaires, messages, the conversation stream and notification replies. */
@Composable
internal fun SecretRequestsBanner(
    api: CairnApi,
    chatId: String,
    active: Boolean,
    agentName: String = "",
) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var pending by remember(api, chatId) { mutableStateOf<SecretRequests?>(null) }
    var selected by remember(api, chatId) { mutableStateOf<String?>(null) }
    var revision by remember(api, chatId) { mutableIntStateOf(0) }
    LaunchedEffect(api, chatId, lifecycle, active, revision) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            do {
                try {
                    val result = api.secretRequests<SecretRequests>(chatId, "list")
                    val current =
                        result.requests.filter { it.status == "pending" || it.status == "approved" }
                    pending = result.copy(requests = current)
                    if (current.none { it.requestId == selected }) selected = null
                    // A failed list says nothing about an idle chat's pending approvals.
                    if (!active && current.isEmpty()) break
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    if (error is ApiException && error.status in setOf(401, 403, 404)) {
                        pending = null
                        selected = null
                        break
                    }
                }
                delay(5000)
            } while (true)
        }
    }
    val current = pending ?: return
    if (current.requests.isEmpty()) return
    OutlinedButton(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp).testTag("secret-requests"),
        onClick = { selected = current.requests.first().requestId },
    ) {
        Icon(CairnIcons.Key, null)
        Spacer(Modifier.width(6.dp))
        Text("1Password · Demandes privées (${current.requests.size})")
    }
    val request = current.requests.firstOrNull { it.requestId == selected } ?: return
    key(api, chatId, current.agentId, request) {
        var busy by remember { mutableStateOf(false) }
        var error by remember { mutableStateOf(false) }
        val scope = rememberCoroutineScope()
        fun decide(action: String, choice: CheckedReference? = null) {
            if (busy) return
            busy = true
            error = false
            scope.launch {
                try {
                    api.secretRequests<JsonObject>(chatId, action, request.requestId, choice)
                    Analytics.secretRequestDecided(action)
                    selected = null
                    // Keep the revoke action visible even if the immediate refresh goes offline.
                    pending =
                        current.copy(
                            requests =
                                current.requests.mapNotNull {
                                    when {
                                        it.requestId != request.requestId -> it
                                        action == "approve" -> it.copy(status = "approved")
                                        else -> null
                                    }
                                }
                        )
                    revision++
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    error = true
                    revision++
                } finally {
                    busy = false
                }
            }
        }
        SecretDialog("Remplissage privé", close = { if (!busy) selected = null }) {
            if (current.requests.size > 1)
                Choice(
                    "Demande",
                    request.requestId,
                    current.requests.mapIndexed { index, entry ->
                        entry.requestId to "${index + 1} · ${entry.origin}"
                    },
                    !busy,
                ) {
                    selected = it
                }
            if (agentName.isNotBlank())
                Text(agentName, style = MaterialTheme.typography.titleMedium)
            Text("Site", style = MaterialTheme.typography.labelLarge)
            Text(request.origin)
            Text("Champ", style = MaterialTheme.typography.labelLarge)
            Text(request.selector)
            val expiration = Instant.ofEpochMilli(request.expiresAt).atZone(ZoneId.systemDefault())
            Text(
                "Un seul remplissage, avant ${expiration.format(DateTimeFormatter.ofPattern("HH:mm:ss"))}. Le site recevra la valeur. Elle ne sera pas ajoutée à la conversation. L’agent conserve son accès 1Password actuel."
            )
            if (error)
                Text(
                    "Impossible de confirmer. Vérifiez la référence et réessayez.",
                    color = MaterialTheme.colorScheme.error,
                )
            if (request.status == "approved") {
                Text("Autorisation en attente d’utilisation")
                Button(onClick = { decide("revoke") }, enabled = !busy) { Text("Révoquer") }
            } else {
                TextButton(onClick = { decide("deny") }, enabled = !busy) { Text("Refuser") }
                ReferenceLookup(
                    load = { api.references<SecretReferences>(current.agentId, "list") }
                ) { catalog ->
                    var selection by remember { mutableStateOf<CheckedReference?>(null) }
                    ReferencePicker(
                        api,
                        current.agentId,
                        catalog,
                        ReferenceSelection(),
                        !busy,
                        true,
                    ) {
                        selection = it
                    }
                    Button(
                        onClick = { decide("approve", selection) },
                        enabled =
                            !busy &&
                                selection != null &&
                                catalog.accounts.any { it.id == selection?.selection?.accountId },
                    ) {
                        Text("Autoriser une fois")
                    }
                }
            }
        }
    }
}
