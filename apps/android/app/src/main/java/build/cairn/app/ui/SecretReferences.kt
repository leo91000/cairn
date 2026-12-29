package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

@Composable
internal fun SecretDialog(
    title: String,
    close: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    Dialog(
        onDismissRequest = close,
        properties =
            DialogProperties(
                securePolicy = SecureFlagPolicy.SecureOn,
                usePlatformDefaultWidth = false,
                decorFitsSystemWindows = false,
            ),
    ) {
        Surface(Modifier.fillMaxSize()) {
            Column(
                Modifier.fillMaxSize()
                    .systemBarsPadding()
                    .imePadding()
                    .verticalScroll(rememberScrollState())
                    .padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(title, style = MaterialTheme.typography.titleLarge)
                content()
                TextButton(onClick = close) { Text("Fermer") }
            }
        }
    }
}

/** Loading or changing the parent selection cancels every in-flight child lookup. */
@Composable
internal fun <T : Any> ReferenceLookup(
    load: suspend () -> T,
    content: @Composable (T) -> Unit,
) {
    var attempt by remember { mutableIntStateOf(0) }
    var error by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<T?>(null) }
    LaunchedEffect(attempt) {
        error = false
        try {
            result = load()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            error = true
        }
    }
    when {
        error -> {
            Text(
                "Impossible de charger les références. Vérifiez les droits accordés.",
                color = MaterialTheme.colorScheme.error,
            )
            TextButton(onClick = { attempt++ }) { Text("Réessayer") }
        }
        result == null -> LinearProgressIndicator()
        else -> content(checkNotNull(result))
    }
}

internal suspend fun verifyReference(
    api: CairnApi,
    agentId: String,
    value: ReferenceSelection,
): CheckedReference? {
    val result =
        try {
            val response = api.references<JsonObject>(agentId, "validate") { value.write(this) }
            val proof = response["verification"] as? JsonPrimitive
            if (
                response["valid"] == JsonPrimitive(true) &&
                    proof?.isString == true &&
                    proof.content.isNotBlank()
            )
                CheckedReference(value, proof.content)
            else null
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            null
        }
    Analytics.secretReferenceChecked(result != null)
    return result
}

@Composable
internal fun ReferencePicker(
    api: CairnApi,
    agentId: String,
    catalog: SecretReferences,
    initial: ReferenceSelection,
    enabled: Boolean,
    offerProfiles: Boolean,
    verified: (CheckedReference?) -> Unit,
) {
    var value by remember { mutableStateOf(initial) }
    fun choose(next: ReferenceSelection) {
        if (next != value) {
            verified(null)
            value = next
        }
    }
    if (catalog.accounts.isEmpty()) {
        Text(
            "Aucun compte 1Password disponible. Accordez d’abord un compte à cet agent et enregistrez ses droits."
        )
        return
    }
    if (offerProfiles && catalog.profiles.isNotEmpty())
        Choice(
            "Référence enregistrée",
            value.profile?.profileId.orEmpty(),
            listOf("" to "Choisir un champ") + catalog.profiles.map { it.profileId to it.name },
            enabled,
        ) { id ->
            val selected = catalog.profiles.find { it.profileId == id }
            choose(
                if (selected == null) ReferenceSelection()
                else ReferenceSelection(selected.accountId, selected.reference, selected)
            )
        }

    if (value.profile == null) {
        Choice(
            "Compte 1Password",
            value.accountId,
            catalog.accounts.map { it.id to it.name },
            enabled,
        ) {
            choose(ReferenceSelection(it))
        }
        if (value.accountId.isBlank()) return
        key(value.accountId) {
            var browsing by remember { mutableStateOf(false) }
            TextButton(
                onClick = {
                    browsing = !browsing
                    if (browsing) choose(ReferenceSelection(value.accountId))
                },
                enabled = enabled,
            ) {
                Text(if (browsing) "Fermer le sélecteur" else "Parcourir les coffres")
            }
            if (browsing)
                BrowseReference(api, agentId, value.accountId, enabled) {
                    choose(ReferenceSelection(value.accountId, it))
                    browsing = false
                }
        }
        ProtectedField(
            "Référence op://",
            value.reference,
            { choose(ReferenceSelection(value.accountId, it)) },
            enabled = enabled,
            keyboardOptions = InputKeyboards.Password,
        )
        Text(
            "Saisissez uniquement la référence du champ. Ne collez jamais sa valeur.",
            style = MaterialTheme.typography.bodySmall,
        )
    } else {
        Text(catalog.accounts.find { it.id == value.accountId }?.name ?: "Compte indisponible")
        Text(value.reference)
    }
    key(value) {
        var checking by remember { mutableStateOf(false) }
        var valid by remember { mutableStateOf<Boolean?>(null) }
        if (checking)
            LaunchedEffect(Unit) {
                val candidate = value
                val result = verifyReference(api, agentId, candidate)
                coroutineContext.ensureActive()
                if (candidate == value) {
                    valid = result != null
                    verified(result)
                    checking = false
                }
            }
        TextButton(
            onClick = {
                verified(null)
                checking = true
            },
            enabled = enabled && value.complete && !checking,
        ) {
            Text(if (checking) "Vérification…" else "Vérifier la référence")
        }
        if (!checking)
            valid?.let {
                Text(
                    if (it) "Référence vérifiée"
                    else "Référence illisible. Vérifiez le champ et les droits."
                )
            }
    }
}

@Composable
private fun BrowseReference(
    api: CairnApi,
    agentId: String,
    accountId: String,
    enabled: Boolean,
    select: (String) -> Unit,
) {
    var vault by remember { mutableStateOf<ReferenceEntry?>(null) }
    var item by remember { mutableStateOf<ReferenceEntry?>(null) }
    vault?.let {
        TextButton(
            onClick = {
                vault = null
                item = null
            },
            enabled = enabled,
        ) {
            Text("Coffre · ${it.name} · Changer")
        }
    }
    item?.let {
        TextButton(onClick = { item = null }, enabled = enabled) {
            Text("Élément · ${it.name} · Changer")
        }
    }
    key(vault, item) {
        ReferenceLookup(
            load = {
                api.references<ReferenceEntries>(agentId, "browse") {
                    put("accountId", accountId)
                    vault?.let { put("vault", it.id) }
                    item?.let { put("item", it.id) }
                }
            }
        ) { entries ->
            val options = entries.items.filter { item == null || !it.reference.isNullOrBlank() }
            if (options.isEmpty()) Text("Aucun résultat disponible.")
            else
                Choice(
                    when {
                        vault == null -> "Coffre"
                        item == null -> "Élément"
                        else -> "Champ"
                    },
                    "",
                    options.map { (it.reference ?: it.id) to it.name },
                    enabled,
                ) { choice ->
                    val selected = options.first { (it.reference ?: it.id) == choice }
                    when {
                        vault == null -> vault = selected
                        item == null -> item = selected
                        else -> select(checkNotNull(selected.reference))
                    }
                }
        }
    }
}

@Composable
internal fun AgentSecretReferences(api: CairnApi, agentId: String, enabled: Boolean) {
    var open by remember(api, agentId) { mutableStateOf(false) }
    OutlinedButton(onClick = { open = true }, enabled = enabled) {
        Text("Références 1Password du navigateur")
    }
    if (!open) return
    var reload by remember { mutableIntStateOf(0) }
    var busy by remember { mutableStateOf(false) }
    SecretDialog("Références du navigateur", close = { if (!busy) open = false }) {
        Text(
            "Ces références utilisent les droits enregistrés. Elles ne donnent aucun accès supplémentaire. Chaque remplissage privé nécessite votre accord. L’agent conserve son accès direct aux comptes accordés."
        )
        key(reload) {
            ReferenceLookup(load = { api.references<SecretReferences>(agentId, "list") }) { catalog
                ->
                ProfileEditor(api, agentId, catalog, busy, { busy = it }) { reload++ }
            }
        }
    }
}

@Composable
private fun ProfileEditor(
    api: CairnApi,
    agentId: String,
    catalog: SecretReferences,
    busy: Boolean,
    setBusy: (Boolean) -> Unit,
    refresh: () -> Unit,
) {
    var editing by remember { mutableStateOf(false) }
    var profile by remember { mutableStateOf<SecretProfile?>(null) }
    var name by remember { mutableStateOf("") }
    var initial by remember { mutableStateOf(ReferenceSelection()) }
    var checked by remember { mutableStateOf<CheckedReference?>(null) }
    var failed by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val current = profile
    fun save(action: String) {
        setBusy(true)
        failed = false
        scope.launch {
            try {
                api.references<JsonObject>(agentId, action) {
                    current?.let { identify(it) }
                    if (action == "save") {
                        put("name", name.trim())
                        checkNotNull(checked).write(this, approval = false)
                    }
                }
                if (action == "save") Analytics.secretReferenceSaved(current != null)
                refresh()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                failed = true
            } finally {
                setBusy(false)
            }
        }
    }
    if (!editing) {
        catalog.profiles.forEach { saved ->
            HorizontalDivider()
            Text(saved.name, style = MaterialTheme.typography.titleMedium)
            Text(saved.reference)
            Row {
                TextButton(
                    onClick = {
                        editing = true
                        profile = saved
                        name = saved.name
                        initial = ReferenceSelection(saved.accountId, saved.reference)
                    }
                ) {
                    Text("Modifier")
                }
                TextButton(
                    onClick = {
                        editing = true
                        name = "Copie de ${saved.name}"
                        initial = ReferenceSelection(saved.accountId)
                    }
                ) {
                    Text("Dupliquer")
                }
            }
        }
        Button(onClick = { editing = true }) { Text("Ajouter une référence") }
        return
    }
    ProtectedField("Nom", name, { name = it }, enabled = !busy)
    ReferencePicker(api, agentId, catalog, initial, !busy, false) { checked = it }
    if (current != null) {
        Text(
            "Modifier ou retirer cette référence révoque les autorisations suivantes. Aucun élément du coffre ne sera supprimé."
        )
        if (current.dependencies.isEmpty()) Text("Aucune autorisation en cours.")
        current.dependencies.forEach {
            Text("Conversation ${it.chatId} · Demande ${it.requestId}")
        }
        TextButton(
            onClick = { if (deleting) save("delete") else deleting = true },
            enabled = !busy,
        ) {
            Text(if (deleting) "Confirmer le retrait" else "Retirer la référence")
        }
    }
    if (failed)
        Text(
            "Opération impossible. Vérifiez la référence ou actualisez les dépendances.",
            color = MaterialTheme.colorScheme.error,
        )
    Button(
        onClick = { save("save") },
        enabled =
            !busy &&
                name.isNotBlank() &&
                checked != null &&
                catalog.accounts.any { it.id == checked?.selection?.accountId },
    ) {
        Text("Enregistrer la référence")
    }
    TextButton(onClick = refresh, enabled = !busy) { Text("Annuler et actualiser") }
}
