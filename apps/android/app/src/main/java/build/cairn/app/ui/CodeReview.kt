package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.TimelineContent
import java.time.Instant
import java.util.UUID
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
internal fun CodeReviewScreen(
    api: CairnApi,
    chat: Chat,
    timeline: List<TimelineCard>,
    report: (Throwable) -> Unit,
    close: () -> Unit,
) {
    key(api, chat.id) {
        // Delivered prompts leave the queue and remain in the loaded conversation timeline.
        val prompts =
            remember(chat.id, chat.messages, timeline) {
                buildMap {
                    chat.messages.forEach {
                        if (it.text.isNotBlank()) put(it.id, reviewPreview(it.text))
                    }
                    for (entry in timeline) {
                        if (entry.chatId != chat.id) continue
                        val message = entry.content as? TimelineContent.A ?: continue
                        val id = message.messageId ?: continue
                        if (message.text.isNotBlank()) put(id, reviewPreview(message.text))
                    }
                }
            }
        val scope = rememberCoroutineScope()
        val state = remember { CodeReviewState(api, chat.id, scope, report) }
        LaunchedEffect(Unit) { Analytics.reviewOpened() }
        val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
        val resumed = lifecycle.isAtLeast(Lifecycle.State.RESUMED)
        LaunchedEffect(
            resumed,
            chat.revision,
            chat.status,
            chat.execution?.status,
            chat.finishedAt,
        ) {
            if (resumed) state.refresh()
        }

        LaunchedEffect(resumed, state.watchingGuide) {
            while (resumed && state.watchingGuide) {
                delay(5000)
                state.checkGuide()
            }
        }

        Dialog(
            onDismissRequest = { state.back(close) },
            properties =
                DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
        ) {
            Surface(Modifier.fillMaxSize()) {
                Column(Modifier.safeDrawingPadding().padding(horizontal = 12.dp)) {
                    val detail = state.detail
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (detail != null) {
                            ActionIcon("Retour", CairnIcons.Back, !state.busy) { state.back(close) }
                        }
                        Text(
                            if (state.notes) "Annotations" else "Revue de code",
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.titleMedium,
                        )
                        ActionIcon("Actualiser", CairnIcons.Retry, !state.busy) {
                            scope.launch { state.refresh() }
                        }
                        ActionIcon("Fermer la revue", CairnIcons.Close, onClick = close)
                    }
                    if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    else HorizontalDivider()
                    state.error?.let { ReviewWarning(it) }
                    if (detail == null) ReviewRevisions(state, prompts)
                    else
                        key(detail.revision.revision) {
                            val file = detail.files.firstOrNull { it.path == state.path }
                            if (!detail.latest && detail.revision.status != "partial")
                                ReviewWarning(
                                    "Révision antérieure. Revenez à la liste pour ouvrir la dernière version."
                                )
                            else if (!detail.current)
                                ReviewWarning(
                                    "Révision incomplète. Le guide et l’envoi nécessitent une révision vérifiée."
                                )
                            val position = rememberLazyListState()
                            Box(Modifier.weight(1f)) {
                                when {
                                    state.notes -> ReviewNotes(state, detail)
                                    file != null -> ReviewDiff(state, file, detail)
                                    else ->
                                        ReviewFiles(
                                            state,
                                            detail,
                                            position,
                                            prompts[detail.revision.turnId],
                                        )
                                }
                            }
                            HorizontalDivider()
                            val editor = state.anchor
                            if (editor != null) {
                                ReviewEditor(state, editor)
                            } else if (state.notes && state.sent && detail.drafts.isEmpty()) {
                                Button(close, Modifier.fillMaxWidth()) {
                                    Text("Retour à la conversation")
                                }
                            } else if (state.notes) {
                                Button(
                                    state::send,
                                    Modifier.fillMaxWidth(),
                                    enabled = detail.canSend && !state.busy,
                                ) {
                                    Text("Envoyer à l’agent (${detail.drafts.size})")
                                }
                            } else {
                                TextButton(
                                    { state.notes = true },
                                    Modifier.fillMaxWidth(),
                                    enabled = !state.busy,
                                ) {
                                    Text("Annotations (${detail.drafts.size})")
                                }
                            }
                        }
                }
            }
        }
    }
}

@Composable
private fun ReviewWarning(text: String) {
    Text(
        text,
        Modifier.padding(vertical = 6.dp).semantics { liveRegion = LiveRegionMode.Polite },
        color = MaterialTheme.colorScheme.error,
        style = MaterialTheme.typography.bodyMedium,
    )
}

private val ReviewRevision.title: String
    get() =
        projectName +
            " · " +
            when (kind) {
                "turn" -> "Tour"
                "local" -> "Modifications locales"
                "branch" -> "Branche"
                "commit" -> "Commit"
                else -> kind
            }

private fun ReviewRevision.description(): String {
    val time = runCatching { date(Instant.parse(createdAt).toEpochMilli()) }.getOrDefault(createdAt)
    return "$time · ${turnId.take(8)} · $status"
}

@Composable
private fun ReviewRevisions(state: CodeReviewState, prompts: Map<String, String>) {
    val projects = remember(state.revisions) { state.revisions.distinctBy { it.projectId } }
    var selected by remember { mutableStateOf<String?>(null) }
    val projectId = selected?.takeIf { id -> projects.any { it.projectId == id } }
    val visible = state.revisions.filter { projectId == null || it.projectId == projectId }
    if (projects.size > 1) {
        LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            item { FilterChip(projectId == null, { selected = null }, { Text("Tous les dépôts") }) }
            items(projects, key = { it.projectId }) { project ->
                FilterChip(
                    projectId == project.projectId,
                    { selected = project.projectId },
                    {
                        val duplicate = projects.count { it.projectName == project.projectName } > 1
                        Text(
                            project.projectName +
                                if (duplicate) " · " + project.projectId.take(8) else ""
                        )
                    },
                )
            }
        }
    }
    LazyColumn {
        if (state.revisions.isEmpty() && !state.busy && state.error == null) {
            item { Text("Aucune révision disponible.", Modifier.padding(vertical = 16.dp)) }
        }
        items(visible, key = { it.revision }) { revision ->
            Column(
                Modifier.fillMaxWidth()
                    .clickable(enabled = !state.busy, role = Role.Button) {
                        state.open(revision)
                    }
                    .padding(vertical = 12.dp)
            ) {
                Text(revision.title, style = MaterialTheme.typography.titleMedium)
                prompts[revision.turnId]?.let {
                    Text(it, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
                Text(revision.description(), style = MaterialTheme.typography.bodySmall)
                Text(
                    "${revision.count} fichier(s)" +
                        if (revision.warnings.isEmpty()) "" else " · Vérification requise",
                    color = MaterialTheme.colorScheme.primary,
                )
            }
            HorizontalDivider()
        }
    }
}

@Composable
private fun ReviewFiles(
    state: CodeReviewState,
    detail: ReviewDetail,
    position: LazyListState,
    prompt: String?,
) {
    val filter = state.filter
    val collapsed = state.collapsed
    val unread = state.unreadOnly
    val readCount = remember(detail.files) { detail.files.count { it.read } }
    val draftCounts = remember(detail.drafts) { detail.drafts.groupingBy { it.path }.eachCount() }
    val groups =
        remember(detail.files, filter, unread) {
            detail.files
                .filterNot { unread && it.read }
                .filter {
                    it.path.contains(filter.trim(), ignoreCase = true) ||
                        it.oldPath?.contains(filter.trim(), ignoreCase = true) == true
                }
                .sortedBy { it.path }
                .groupBy { it.path.substringBeforeLast('/', "") }
        }
    val revision = detail.revision
    LazyColumn(Modifier.testTag("review-files"), state = position) {
        item {
            Text(
                revision.title,
                Modifier.padding(top = 12.dp),
                style = MaterialTheme.typography.titleMedium,
            )
            prompt?.let { Text(it, maxLines = 2, overflow = TextOverflow.Ellipsis) }
            Text(revision.description(), style = MaterialTheme.typography.bodySmall)
            if (revision.head != null || revision.base != null) {
                Text(
                    "${revision.base?.take(12) ?: "—"} → ${revision.head?.take(12) ?: "—"}",
                    fontFamily = FontFamily.Monospace,
                )
            }
            revision.warnings.forEach { ReviewWarning(it) }
            if (detail.current) {
                TextButton(state::showGuide, enabled = !state.busy) { Text("Guide de revue") }
                state.guide?.let { Text(it, Modifier.padding(bottom = 12.dp)) }
            }
            if (detail.files.isNotEmpty())
                SearchField("Filtrer par chemin", filter) { state.filter = it }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "$readCount / ${detail.files.size} fichiers lus",
                    Modifier.weight(1f),
                    color = MaterialTheme.colorScheme.primary,
                )
                if (detail.files.isNotEmpty())
                    FilterChip(
                        selected = unread,
                        onClick = { state.unreadOnly = !unread },
                        label = { Text("Non lus") },
                    )
            }
            if (detail.files.isNotEmpty()) {
                LinearProgressIndicator(
                    progress = { readCount.toFloat() / detail.files.size },
                    modifier = Modifier.fillMaxWidth(),
                )
                if (groups.isEmpty())
                    Text(
                        if (unread && readCount == detail.files.size) "Tous les fichiers sont lus."
                        else "Aucun fichier correspondant.",
                        Modifier.padding(vertical = 12.dp),
                    )
            }
        }
        groups.forEach { (folder, files) ->
            val hidden = collapsed[folder] == true && filter.isEmpty()
            if (folder.isNotEmpty())
                item(key = "folder:$folder") {
                    TextButton(
                        { collapsed[folder] = !hidden },
                        enabled = filter.isEmpty(),
                    ) {
                        Text((if (hidden) "▸ " else "▾ ") + "$folder/ (${files.size})")
                    }
                }
            if (!hidden)
                items(files, key = { "file:${it.path}" }) { file ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(
                            Modifier.weight(1f)
                                .clickable(enabled = !state.busy, role = Role.Button) {
                                    state.showFile(file)
                                }
                                .padding(vertical = 10.dp)
                        ) {
                            Text(
                                file.path.substringAfterLast('/'),
                                style = MaterialTheme.typography.titleSmall,
                            )
                            draftCounts[file.path]?.let {
                                Text(
                                    "Brouillons · $it",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.primary,
                                )
                            }
                            ReviewFileInfo(file)
                        }
                        ReadMark(state, file)
                    }
                    HorizontalDivider()
                }
        }
    }
}

@Composable
private fun ReadMark(state: CodeReviewState, file: ReviewFile) {
    Checkbox(
        file.read,
        { state.mark(file) },
        Modifier.semantics { contentDescription = "Fichier lu : ${file.path}" },
        enabled = !state.busy,
    )
}

@Composable
private fun ReviewFileInfo(file: ReviewFile) {
    file.oldPath?.takeIf { it != file.path }?.let { Text("Ancien chemin : $it") }
    val kind =
        when (file.kind) {
            "added" -> "Ajout"
            "deleted" -> "Suppression"
            "modified" -> "Modification"
            "renamed" -> "Renommage"
            "conflict" -> "Conflit"
            else -> file.kind
        }
    Text(
        "$kind · " +
            (if (file.binary) "Binaire" else "+${file.added} −${file.removed}") +
            (if (file.truncated) " · Diff tronqué" else ""),
        style = MaterialTheme.typography.bodySmall,
    )
    if (file.oldMode != file.newMode) {
        Text(
            "Mode Git · ${file.oldMode ?: "—"} → ${file.newMode ?: "—"}",
            style = MaterialTheme.typography.bodySmall,
        )
    }
    if (file.oldNoNewline || file.newNoNewline) {
        val side =
            when {
                file.oldNoNewline && file.newNoNewline -> "avant et après"
                file.oldNoNewline -> "avant"
                else -> "après"
            }
        Text("Saut de ligne final absent · $side", style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
private fun ReviewDiff(state: CodeReviewState, file: ReviewFile, detail: ReviewDetail) {
    val provisional = detail.revision.status == "partial"
    val annotated =
        remember(detail.drafts, file.path) {
            detail.drafts
                .filter { it.path == file.path && !it.stale }
                .map { it.side to it.line }
                .toSet()
        }
    LazyColumn(Modifier.testTag("review-diff")) {
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(file.path, style = MaterialTheme.typography.titleMedium)
                    ReviewFileInfo(file)
                }
                ReadMark(state, file)
            }
            if (state.lines.isNotEmpty())
                Text(
                    if (provisional)
                        "Ce diff peut encore changer. Attendez la fin du tour pour annoter."
                    else "Avant / Après · Touchez un numéro pour annoter.",
                    style = MaterialTheme.typography.bodySmall,
                )
            if (state.lines.isEmpty() && state.nextOffset == null && !state.busy)
                Text("Aucune ligne de texte à afficher.")
        }
        items(state.lines) { line ->
            val tint =
                when {
                    line.newLine == null -> MaterialTheme.colorScheme.errorContainer
                    line.oldLine == null -> MaterialTheme.colorScheme.tertiaryContainer
                    else -> Color.Transparent
                }
            Row(
                Modifier.fillMaxWidth().background(tint),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                listOf("old" to line.oldLine, "new" to line.newLine).forEach { (side, number) ->
                    if (number == null) Spacer(Modifier.width(52.dp))
                    else {
                        val label = if (side == "old") "Avant" else "Après"
                        Box(
                            Modifier.width(52.dp)
                                .heightIn(min = 48.dp)
                                .clickable(
                                    enabled = !provisional && !state.busy && state.anchor == null,
                                    role = Role.Button,
                                ) {
                                    state.anchor = ReviewAnchor(side, number, line.text)
                                }
                                .semantics { contentDescription = "$label, ligne $number" },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                (if ((side to number) in annotated) "•" else "") + number,
                                style = MaterialTheme.typography.labelSmall,
                            )
                        }
                    }
                }
                Text(
                    reviewCode(
                        file.path,
                        line.text,
                        when {
                            line.newLine == null -> "− "
                            line.oldLine == null -> "+ "
                            else -> "  "
                        },
                    ),
                    Modifier.weight(1f).padding(vertical = 12.dp),
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }
        if (state.nextOffset != null)
            item {
                TextButton(state::loadMore, enabled = !state.busy) { Text("Charger la suite") }
            }
    }
}

@Composable
private fun ReviewEditor(state: CodeReviewState, target: ReviewAnchor) {
    var comment by remember(target) { mutableStateOf("") }
    val (field, edit) = protectedEditor(comment) { comment = it }
    val exceedsLimit = comment.codePointCount(0, comment.length) > 2000
    val id = remember(target, comment.trim()) { UUID.randomUUID() }
    val side = if (target.side == "old") "Avant" else "Après"
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
        Text(
            reviewCode(state.path.orEmpty(), target.text),
            fontFamily = FontFamily.Monospace,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        OutlinedTextField(
            field,
            edit,
            Modifier.fillMaxWidth().testTag("review-comment"),
            enabled = !state.busy,
            maxLines = 4,
            label = { Text("Commentaire · $side · ligne ${target.number}") },
            isError = exceedsLimit,
        )
        if (exceedsLimit) ReviewWarning("Limitez le commentaire à 2 000 caractères.")
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
            TextButton({ state.anchor = null }, enabled = !state.busy) { Text("Annuler") }
            Button(
                { state.add(comment, id) },
                enabled = !state.busy && comment.isNotBlank() && !exceedsLimit,
            ) {
                Text("Ajouter")
            }
        }
    }
}

@Composable
private fun ReviewNotes(state: CodeReviewState, detail: ReviewDetail) {
    LazyColumn {
        item {
            Text(
                when {
                    state.sent && detail.drafts.isEmpty() -> "Annotations envoyées."
                    detail.drafts.isEmpty() ->
                        "Touchez un numéro dans le diff pour ajouter une annotation."
                    detail.drafts.any { it.stale } ->
                        "Retirez les annotations obsolètes avant l’envoi."
                    else ->
                        "Ces brouillons sont privés. L’envoi les regroupera dans un seul message."
                },
                Modifier.padding(vertical = 12.dp),
            )
        }
        items(detail.drafts, key = { it.id }) { draft ->
            val side = if (draft.side == "old") "Avant" else "Après"
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f).padding(vertical = 12.dp)) {
                    Text(
                        "${draft.path} · $side · ${draft.line}",
                        style = MaterialTheme.typography.titleSmall,
                    )
                    if (draft.stale) ReviewWarning("Obsolète")
                    else if (draft.moved)
                        Text("Repositionnée", color = MaterialTheme.colorScheme.primary)
                    Text(
                        reviewCode(draft.path, draft.excerpt),
                        fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.bodySmall,
                    )
                    Text(draft.comment)
                }
                ActionIcon("Retirer l’annotation", CairnIcons.Trash, !state.busy) {
                    state.remove(draft)
                }
            }
            HorizontalDivider()
        }
    }
}
