package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnApi
import build.cairn.contracts.ConversationGroup
import build.cairn.contracts.OrganizationAction
import build.cairn.contracts.OrganizeChatsInput
import build.cairn.contracts.organizeChats
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Owned by one screen for one account and installation. Serialize edits with background refresh.
 */
internal class ConversationGroups(private val api: CairnApi, private val scope: CoroutineScope) {
    var list by mutableStateOf<List<ConversationGroup>>(emptyList())
        private set

    private var inFlight by mutableStateOf<OrganizationAction?>(null)

    val pending: Boolean
        get() = inFlight != null

    // Refreshes and queue membership changes do not own the editor's draft.
    val savingEditor: Boolean
        get() =
            when (inFlight) {
                is OrganizationAction.B,
                is OrganizationAction.C,
                is OrganizationAction.D -> true
                else -> false
            }

    var loaded by mutableStateOf(false)
        private set

    private var listError by mutableStateOf(false)
    var editError by mutableStateOf(false)
        private set

    val error: Boolean
        get() = listError || editError

    fun submit(
        operation: OrganizationAction = OrganizationAction.A(),
        automatic: Boolean = false,
        done: () -> Unit = {},
    ) {
        if (pending) return
        inFlight = operation
        if (!automatic) editError = false
        scope.launch {
            try {
                list = api.organizeChats(OrganizeChatsInput(operation)).groups
                loaded = true
                listError = false
                val action =
                    when (operation) {
                        is OrganizationAction.A -> null
                        is OrganizationAction.B -> "create"
                        is OrganizationAction.C -> "rename"
                        is OrganizationAction.D -> "delete"
                        is OrganizationAction.E -> "add"
                        is OrganizationAction.F -> "remove"
                    }
                if (action != null)
                    Analytics.track("conversation_group_changed", mapOf("action" to action))
                done()
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (operation is OrganizationAction.A) listError = true else editError = true
            } finally {
                inFlight = null
            }
        }
    }
}

@Composable
internal fun rememberGroups(api: CairnApi): ConversationGroups {
    val scope = rememberCoroutineScope()
    val groups = remember(api) { ConversationGroups(api, scope) }
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(owner, groups) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                groups.submit(automatic = true)
                delay(30_000)
            }
        }
    }
    return groups
}

@Composable
internal fun GroupManager(
    groups: ConversationGroups,
    members: Set<String>,
    close: () -> Unit,
    deleted: (String) -> Unit,
    choose: (String) -> Unit,
) {
    var editing by remember { mutableStateOf(false) }
    var selected by remember { mutableStateOf<ConversationGroup?>(null) }
    var deleting by remember { mutableStateOf(false) }
    var name by remember { mutableStateOf("") }
    var query by remember { mutableStateOf("") }
    Dialog(
        onDismissRequest = { if (!groups.savingEditor) close() },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Surface(Modifier.fillMaxSize()) {
            Column(
                Modifier.fillMaxSize()
                    .safeDrawingPadding()
                    .imePadding()
                    .padding(horizontal = 16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    TextButton(onClick = close) { Text("Fermer") }
                    TextButton(
                        onClick = {
                            selected = null
                            name = ""
                            editing = true
                        }
                    ) {
                        Text("Créer un groupe")
                    }
                }
                Text("Mes groupes", style = MaterialTheme.typography.titleLarge)
                if (groups.error)
                    TextButton(onClick = { groups.submit() }) {
                        Text("Groupes indisponibles · Réessayer")
                    }
                if (groups.list.size > 6 || query.isNotEmpty())
                    SearchField("Filtrer mes groupes", query, Modifier.testTag("group-filter")) {
                        query = it
                    }
                LazyColumn(Modifier.fillMaxWidth().weight(1f)) {
                    item {
                        Text(
                            "Regroupez vos conversations par objectif, même si leurs projets diffèrent."
                        )
                    }
                    items(
                        groups.list.filter { it.name.contains(query, ignoreCase = true) },
                        key = { it.id },
                    ) { group ->
                        TextButton(onClick = { choose(group.id) }) {
                            Text("${group.name} (${group.chatIds.count { it in members }})")
                        }
                        Row {
                            TextButton(
                                onClick = {
                                    selected = group
                                    name = group.name
                                    editing = true
                                }
                            ) {
                                Text("Renommer")
                            }
                            TextButton(
                                onClick = {
                                    selected = group
                                    deleting = true
                                }
                            ) {
                                Text("Supprimer")
                            }
                        }
                        HorizontalDivider()
                    }
                }
            }
        }
    }
    if (editing || deleting) {
        fun finish() {
            editing = false
            deleting = false
        }

        fun cancel() {
            if (!groups.savingEditor) finish()
        }

        val group = selected
        val nameTooLong = name.codePointCount(0, name.length) > 80
        AlertDialog(
            onDismissRequest = ::cancel,
            title = {
                Text(
                    if (deleting) "Supprimer le groupe ?"
                    else if (group == null) "Nouveau groupe" else "Renommer le groupe"
                )
            },
            text = {
                Column {
                    if (deleting) Text("Les conversations de « ${group?.name} » seront conservées.")
                    else
                        OutlinedTextField(
                            name,
                            { if (!groups.savingEditor) name = it },
                            Modifier.testTag("group-name"),
                            enabled = !groups.savingEditor,
                            label = { Text("Objectif") },
                            isError = nameTooLong,
                            supportingText =
                                if (nameTooLong) {
                                    { Text("80 caractères maximum.") }
                                } else null,
                            singleLine = true,
                        )
                    if (groups.editError)
                        Text(
                            "Modification impossible. Réessayez.",
                            color = MaterialTheme.colorScheme.error,
                        )
                }
            },
            confirmButton = {
                Button(
                    modifier = Modifier.testTag("group-edit-confirm"),
                    enabled = !groups.pending && (deleting || (!nameTooLong && name.isNotBlank())),
                    onClick = {
                        val change =
                            when {
                                deleting && group != null ->
                                    OrganizationAction.D(groupId = group.id)
                                group != null ->
                                    OrganizationAction.C(groupId = group.id, name = name.trim())
                                else -> OrganizationAction.B(name = name.trim())
                            }
                        groups.submit(change) {
                            finish()
                            query = ""
                            if (change is OrganizationAction.D) {
                                deleted(change.groupId)
                                close()
                            }
                        }
                    },
                ) {
                    Text(if (deleting) "Supprimer" else "Enregistrer")
                }
            },
            dismissButton = {
                TextButton(onClick = ::cancel, enabled = !groups.savingEditor) { Text("Annuler") }
            },
        )
    }
}
