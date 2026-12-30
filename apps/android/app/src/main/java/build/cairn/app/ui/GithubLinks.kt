@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.ApiException
import build.cairn.app.data.CairnApi
import build.cairn.app.data.Chat
import build.cairn.contracts.GithubLink
import build.cairn.contracts.GithubLinks
import build.cairn.contracts.GithubProject
import build.cairn.contracts.ListGithubLinksInput
import build.cairn.contracts.UpdateGithubLinksInput
import build.cairn.contracts.listGithubLinks
import build.cairn.contracts.updateGithubLinks
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

private val events =
    linkedMapOf(
        "comments" to "Commentaires humains",
        "reviews" to "Décisions de revue",
        "failures" to "Contrôle requis en échec ou annulé",
        "success" to "Tous les contrôles requis satisfaits",
        "conflicts" to "Conflits ou mise à jour requise",
        "approval_required" to "Approbation requise",
        "queue" to "Sortie de la file de fusion",
        "merged" to "Fusion",
        "closed" to "Fermeture",
        "reopened" to "Réouverture",
    )

internal fun githubEvents(kind: String) = events.filterKeys {
    if (kind == "pull") it != "reopened" else it in setOf("comments", "closed", "reopened")
}

private val blockers =
    mapOf(
        "behind" to "Mise à jour requise",
        "conflicting" to "Conflit",
        "draft" to "Brouillon",
        "blocked" to "Fusion bloquée",
        "changes_requested" to "Modifications demandées",
        "review_required" to "Revue requise",
        "failure" to "Échec",
        "cancelled" to "Annulation",
        "checks_unknown" to "Contrôles inconnus",
    )

private fun labels(values: List<String>) =
    values.joinToString(" · ") {
        events[it] ?: blockers[it] ?: it.replace('_', ' ')
    }

private val itemReference =
    Regex(
        """(?:https://github\.com/([^/]+/[^/]+)/(?:pull|issues)/(\d+)/?|([^#]+)#(\d+))""",
        RegexOption.IGNORE_CASE,
    )

internal fun githubLookup(raw: String): ListGithubLinksInput? {
    val (repo, num, short, id) = itemReference.matchEntire(raw.trim())?.destructured ?: return null
    val repository = repo.ifEmpty { short }
    val number = num.ifEmpty { id }.toIntOrNull()?.takeIf { it > 0 } ?: return null
    if (!validGithubRepository(repository)) return null
    return ListGithubLinksInput(repository = repository, number = number)
}

private fun GithubLink.action(name: String) =
    UpdateGithubLinksInput(
        action = name,
        chatId = chatId,
        projectId = projectId,
        repository = repository,
        kind = kind,
        number = number,
    )

private data class ItemKey(
    val chatId: String,
    val projectId: String,
    val repository: String,
    val kind: String,
    val number: Int,
)

private data class FollowEditor(val item: ItemKey, val headSha: String?, val revision: String)

private fun GithubLink.key() = ItemKey(chatId, projectId, repository.lowercase(), kind, number)

private fun UpdateGithubLinksInput.key() =
    ItemKey(chatId, projectId, requireNotNull(repository).lowercase(), kind, number)

private class GithubList(val api: CairnApi, val query: ListGithubLinksInput) {
    var data by mutableStateOf<GithubLinks?>(null)
    var error by mutableStateOf<String?>(null)
    var busy by mutableStateOf(false)
    val refreshing = mutableStateMapOf<ItemKey, Long?>()
    private var revision = 0

    private fun accept(next: GithubLinks) {
        data = next
        refreshing.keys.toList().forEach { key ->
            val current = next.links.find { it.key() == key }
            if (current == null || current.unavailable || current.observedAt != refreshing[key])
                refreshing.remove(key)
        }
    }

    suspend fun load() {
        if (busy) return
        val version = ++revision
        try {
            val result = api.listGithubLinks(query)
            if (version == revision) {
                accept(result)
                error = null
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (version == revision) {
                data = null
                error = (e as? ApiException)?.message ?: "Impossible de charger les liens GitHub."
            }
        }
    }

    suspend fun change(input: UpdateGithubLinksInput): Boolean {
        if (busy) return false
        busy = true
        error = null
        revision++
        var success = false
        try {
            val result = api.updateGithubLinks(input)
            if (query.chatId != null) {
                if (input.action == "link" || input.action == "refresh") {
                    val key = input.key()
                    refreshing[key] = data?.links?.find { it.key() == key }?.observedAt
                }
                accept(result)
            }
            success = true
            return true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error =
                (e as? ApiException)?.message
                    ?: "Résultat inconnu. Vérifiez le suivi avant de réessayer."
            return false
        } finally {
            busy = false
            Analytics.githubLinkUpdated(input, success)
        }
    }
}

@Composable
private fun rememberLinks(api: CairnApi, query: ListGithubLinksInput): GithubList {
    val list = remember(api, query) { GithubList(api, query) }
    val waiting =
        list.refreshing.isNotEmpty() ||
            list.data?.links.orEmpty().any { it.observedAt == null && !it.unavailable }
    Poll(list, if (waiting) 3000 else 60000) { list.load() }
    return list
}

@Composable
private fun GithubSheet(
    title: String,
    list: GithubList,
    close: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scope = rememberCoroutineScope()
    val busy by rememberUpdatedState(list.busy)
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState =
            rememberModalBottomSheetState(
                skipPartiallyExpanded = true,
                confirmValueChange = { it != SheetValue.Hidden || !busy },
            ),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                ActionIcon("Fermer", CairnIcons.Close, enabled = !list.busy, onClick = close)
            }
            list.error?.let { error ->
                Text(error, color = MaterialTheme.colorScheme.error)
                TextButton(onClick = { scope.launch { list.load() } }) { Text("Recharger") }
            }
            if (list.busy || (list.data == null && list.error == null))
                LinearProgressIndicator(Modifier.fillMaxWidth())
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                content = content,
            )
        }
    }
}

@Composable
internal fun GithubInbox(api: CairnApi, chats: List<Chat>, openChat: (String) -> Unit) {
    val inbox = rememberLinks(api, ListGithubLinksInput(alertsOnly = true))
    val count = inbox.data?.links.orEmpty().size
    var open by remember { mutableStateOf(false) }
    BadgedBox(badge = { if (count > 0) Badge { Text(count.toString()) } }) {
        RoundAction(
            "Rappels et recherche GitHub",
            CairnIcons.Branch,
            container = MaterialTheme.colorScheme.surface.copy(alpha = .93f),
            outlined = true,
        ) {
            Analytics.track("github_links_opened", mapOf("surface" to "fil"))
            open = true
        }
    }
    if (!open) return
    var text by remember { mutableStateOf("") }
    val lookup = githubLookup(text)
    var search by remember { mutableStateOf<ListGithubLinksInput?>(null) }
    val list = search?.let { rememberLinks(api, it) } ?: inbox
    val scope = rememberCoroutineScope()
    GithubSheet("Suivi GitHub", list, { open = false }) {
        OutlinedTextField(
            text,
            {
                text = it
                search = null
            },
            modifier = Modifier.fillMaxWidth().testTag("github-query"),
            label = { Text("propriétaire/dépôt#123 ou URL GitHub") },
            enabled = !list.busy,
            singleLine = true,
        )
        Row {
            FilledTonalButton(
                enabled = lookup != null && !list.busy,
                onClick = { search = lookup },
            ) {
                Text("Rechercher")
            }
            if (text.isNotBlank())
                TextButton(
                    onClick = {
                        text = ""
                        search = null
                    }
                ) {
                    Text("Effacer")
                }
        }
        SignalSection(if (search == null) "Mes rappels" else "Conversations liées")
        val results = list.data?.links
        if (results?.isEmpty() == true) Text(if (search == null) "Aucun rappel." else "Aucun lien.")
        results.orEmpty().forEach { link ->
            ItemSummary(link)
            val title = chats.find { it.id == link.chatId }?.title.orEmpty()
            SignalRow(
                title.ifBlank { "Ouvrir la conversation" },
                leading = { RowMark(CairnIcons.Chat) },
            ) {
                open = false
                openChat(link.chatId)
            }
            if (link.alerts.isNotEmpty()) {
                TextButton(
                    enabled = !list.busy,
                    onClick = {
                        scope.launch {
                            if (list.change(link.action("ack"))) {
                                list.load()
                                if (list !== inbox) inbox.load()
                            }
                        }
                    },
                ) {
                    Text("Effacer ce rappel")
                }
            }
            HorizontalDivider()
        }
    }
}

@Composable
internal fun ConversationGithubLinks(
    api: CairnApi,
    chat: Chat,
    queueEmpty: Boolean,
    close: () -> Unit,
) {
    val list = rememberLinks(api, ListGithubLinksInput(chatId = chat.id))
    val scope = rememberCoroutineScope()
    var editor by remember { mutableStateOf<FollowEditor?>(null) }
    LaunchedEffect(Unit) {
        Analytics.track("github_links_opened", mapOf("surface" to "conversation"))
    }

    GithubSheet("PR et tickets GitHub", list, close) {
        val data = list.data ?: return@GithubSheet
        if (data.projects.isNotEmpty()) {
            AddGithubLink(data.projects, chat, list)
        } else if (data.links.isEmpty()) {
            Text("Aucun lien. Le suivi nécessite un projet GitHub accessible à l’agent.")
        }
        data.links.forEach { link ->
            key(link.key()) {
                HorizontalDivider()
                val refreshing = link.key() in list.refreshing
                ItemSummary(link, refreshing)
                if (data.projects.shareOrigin(link.repository)) {
                    Text(
                        "Projet · ${link.projectId.take(8)}",
                        style = MaterialTheme.typography.labelMedium,
                    )
                }
                val active = !list.busy && !refreshing
                val current = editor?.takeIf { it.item == link.key() }
                var removing by remember { mutableStateOf(false) }
                fun change(name: String) {
                    scope.launch { list.change(link.action(name)) }
                }
                FlowRow {
                    if (link.alerts.isNotEmpty()) {
                        TextButton(enabled = !list.busy, onClick = { change("ack") }) {
                            Text("Effacer ce rappel")
                        }
                    }
                    TextButton(onClick = { change("refresh") }, enabled = active) {
                        Text("Actualiser")
                    }
                    TextButton(onClick = { removing = true }, enabled = !list.busy) {
                        Text("Délier")
                    }
                    FilledTonalButton(
                        onClick = {
                            editor =
                                if (current != null) null
                                else FollowEditor(link.key(), link.headSha, chat.revision)
                        },
                        enabled = !list.busy,
                    ) {
                        Text(if (current != null) "Réduire" else "Configurer le suivi")
                    }
                }
                if (removing) {
                    AlertDialog(
                        onDismissRequest = { removing = false },
                        title = { Text("Délier ${link.repository} #${link.number} ?") },
                        text = {
                            Text(
                                "Cela supprime les rappels de tous les comptes et annule l’attente programmée pour ce lien."
                            )
                        },
                        confirmButton = {
                            TextButton(
                                onClick = {
                                    removing = false
                                    change("unlink")
                                }
                            ) {
                                Text("Confirmer")
                            }
                        },
                        dismissButton = {
                            TextButton(onClick = { removing = false }) { Text("Annuler") }
                        },
                    )
                }
                if (current != null) {
                    if (current.headSha != link.headSha) {
                        Text(
                            "Le commit a changé. Fermez le suivi et vérifiez la nouvelle version.",
                            color = MaterialTheme.colorScheme.error,
                        )
                    } else
                        key(link.events) {
                            WatchOptions(link, chat, current.revision, active, queueEmpty) { input
                                ->
                                scope.launch {
                                    if (list.change(input)) {
                                        editor = null
                                        if (input.action == "wait") close()
                                    }
                                }
                            }
                        }
                }
            }
        }
    }
}

private fun List<GithubProject>.shareOrigin(repository: String) =
    count { it.repository.equals(repository, ignoreCase = true) } > 1

@Composable
private fun AddGithubLink(projects: List<GithubProject>, chat: Chat, list: GithubList) {
    var projectId by remember { mutableStateOf(chat.projectId) }
    val project = projects.find { it.projectId == projectId } ?: projects.first()
    fun label(value: GithubProject) =
        if (projects.shareOrigin(value.repository))
            "${value.repository} · ${value.projectId.take(8)}"
        else value.repository
    var menu by remember { mutableStateOf(false) }
    var kind by remember { mutableStateOf("pull") }
    var number by
        remember(project.projectId, project.repository.lowercase(), kind) { mutableStateOf("") }
    val id = number.toIntOrNull()?.takeIf { it > 0 }
    val duplicate =
        list.data?.links.orEmpty().any {
            it.projectId == project.projectId &&
                it.repository.equals(project.repository, ignoreCase = true) &&
                it.number == id
        }
    val scope = rememberCoroutineScope()
    Box {
        OutlinedButton(onClick = { menu = true }, enabled = !list.busy) {
            Text(label(project), Modifier.weight(1f, fill = false))
            Icon(CairnIcons.Down, "Choisir un dépôt")
        }
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            projects.forEach {
                DropdownMenuItem(
                    text = { Text(label(it)) },
                    onClick = {
                        projectId = it.projectId
                        menu = false
                    },
                )
            }
        }
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        FilterChip(kind == "pull", { kind = "pull" }, { Text("PR") }, enabled = !list.busy)
        FilterChip(kind == "issue", { kind = "issue" }, { Text("Ticket") }, enabled = !list.busy)
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        OutlinedTextField(
            number,
            { number = it },
            Modifier.weight(1f).testTag("github-number"),
            label = { Text("Numéro") },
            enabled = !list.busy,
            singleLine = true,
            isError = number.isNotEmpty() && id == null,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        )
        Button(
            enabled = id != null && !list.busy && !duplicate,
            onClick = {
                if (id != null) {
                    val request =
                        UpdateGithubLinksInput(
                            action = "link",
                            chatId = chat.id,
                            projectId = project.projectId,
                            repository = project.repository,
                            kind = kind,
                            number = id,
                        )
                    scope.launch { if (list.change(request)) number = "" }
                }
            },
        ) {
            Text("Lier")
        }
    }
    if (duplicate) Text("Déjà lié à cette conversation.")
}

private val observedTime = DateTimeFormatter.ofPattern("dd/MM à HH:mm:ss")

@Composable
private fun ItemSummary(link: GithubLink, refreshing: Boolean = false) {
    val pull = link.kind == "pull"
    val name = if (pull) "PR" else "Ticket"
    val repo = link.repository
    val label = "$repo · $name #${link.number}"
    if (validGithubRepository(repo) && link.number > 0) {
        val path = if (pull) "pull" else "issues"
        WaitLinks(listOf(WaitLink(label, "https://github.com/$repo/$path/${link.number}", repo)))
    } else Text(label)
    when {
        refreshing -> Text("Actualisation en cours…")
        link.unavailable ->
            Text(
                "État inconnu. Vérifiez l’accès à GitHub ou actualisez.",
                color = MaterialTheme.colorScheme.error,
            )
        link.observedAt == null -> Text("Vérification en cours…")
        else -> {
            val state =
                when (link.status) {
                    "open" -> "Ouvert"
                    "closed" -> "Fermé"
                    "merged" -> "Fusionné"
                    else -> "État inconnu"
                }
            val at = Instant.ofEpochMilli(link.observedAt).atZone(ZoneId.systemDefault())
            Text(
                "$state · Vérifié le ${observedTime.format(at)}",
                style = MaterialTheme.typography.labelLarge,
            )
            if (pull) {
                val merge =
                    when (link.mergeable) {
                        "conflicting" -> "Conflit"
                        "mergeable" -> "Sans conflit"
                        else -> "Fusion inconnue"
                    }
                val review =
                    when (link.review) {
                        "approved" -> "Approuvé"
                        "changes_requested" -> "Modifications demandées"
                        "review_required" -> "Revue requise"
                        else -> "Avis inconnu"
                    }
                val checks =
                    when (link.checks) {
                        "failure" -> "Échec"
                        "cancelled" -> "Annulation"
                        "success" -> "Satisfaits"
                        "pending" -> "En attente"
                        "no_required_checks" -> "Aucun requis"
                        else -> "État inconnu"
                    }
                Text(
                    listOfNotNull(link.headSha?.take(8), merge, review, "Contrôles · $checks")
                        .joinToString(" · ")
                )
            }
            if (link.blocking.isNotEmpty())
                Text("Blocages · ${labels(link.blocking)}", color = MaterialTheme.colorScheme.error)
        }
    }
    if (link.alerts.isNotEmpty())
        Text("Rappel · ${labels(link.alerts)}", color = MaterialTheme.colorScheme.primary)
    if (link.events.isNotEmpty())
        Text("Mes alertes · ${labels(link.events)}", style = MaterialTheme.typography.bodySmall)
}

@Composable
private fun WatchOptions(
    link: GithubLink,
    chat: Chat,
    revision: String,
    enabled: Boolean,
    queueEmpty: Boolean,
    change: (UpdateGithubLinksInput) -> Unit,
) {
    var selected by remember { mutableStateOf(link.events.toSet()) }
    var seconds by remember { mutableStateOf("3600") }
    val timeout = seconds.toIntOrNull()?.takeIf { it in 1..86400 }
    val ready =
        !link.unavailable &&
            link.observedAt != null &&
            (link.kind == "issue" || link.status == "open")
    val turn = chat.execution?.chatExecution
    val followsPlan = turn?.plan == true || (turn?.operation == "compact" && turn.afterPlan == true)
    val idle =
        queueEmpty &&
            !chat.environmentExpired &&
            chat.execution?.status == "succeeded" &&
            chat.wakeup == null &&
            !chat.paused
    val canWait = idle && ready && (link.kind == "issue" || link.headSha?.length == 40)
    Text("Événements", style = MaterialTheme.typography.titleSmall)
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        githubEvents(link.kind).forEach { (event, text) ->
            FilterChip(
                selected = event in selected,
                onClick = {
                    selected = if (event in selected) selected - event else selected + event
                },
                label = { Text(text) },
                enabled = enabled && ready,
            )
        }
    }
    Text(
        "Les rappels personnels apparaissent dans le Fil et suivent les nouveaux commits, sans relancer l’agent."
    )
    FlowRow {
        FilledTonalButton(
            enabled = enabled && ready && selected.isNotEmpty() && selected != link.events.toSet(),
            onClick = { change(link.action("remind").copy(events = selected.toList())) },
        ) {
            Text("Enregistrer mes rappels")
        }
        if (link.events.isNotEmpty()) {
            TextButton(
                enabled = enabled,
                onClick = { change(link.action("remind").copy(events = emptyList())) },
            ) {
                Text("Désactiver mes rappels")
            }
        }
    }
    if (revision != chat.revision) {
        Text(
            "La conversation a changé. Vérifiez-la avant de programmer une reprise.",
            color = MaterialTheme.colorScheme.error,
        )
    } else if (followsPlan) {
        Text(
            "Après un tour en mode Plan, terminez un tour hors de ce mode avant de programmer une reprise. Les rappels personnels restent disponibles."
        )
    } else if (canWait) {
        val fence =
            link.headSha
                ?.let {
                    " Un changement du commit ${it.take(8)} ou la fermeture de la PR termine aussi l’attente."
                }
                .orEmpty()
        Text(
            "L’agent reprend une fois au premier événement ou à l’échéance, selon sa mission.$fence Un nouveau message ou un arrêt annule l’attente."
        )
        OutlinedTextField(
            seconds,
            { seconds = it },
            label = { Text("Délai maximal en secondes (1 à 86 400)") },
            singleLine = true,
            isError = timeout == null,
            enabled = enabled,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        )
        Button(
            enabled = enabled && selected.isNotEmpty() && timeout != null,
            onClick = {
                change(
                    link
                        .action("wait")
                        .copy(
                            events = selected.toList(),
                            headSha = link.headSha,
                            expectedRevision = revision,
                            timeoutSeconds = timeout,
                        )
                )
            },
        ) {
            Text("Programmer la reprise de l’agent")
        }
    } else
        Text(
            "Pour programmer une reprise, le dernier tour doit avoir réussi, sans pause ni attente en cours. L’état GitHub doit être disponible."
        )
}
