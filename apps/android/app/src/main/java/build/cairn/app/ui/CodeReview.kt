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
                    val listPosition = rememberLazyListState()
                    var selectedProject by remember { mutableStateOf<String?>(null) }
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
                    if (detail == null) {
                        ReviewRevisions(state, prompts, listPosition, selectedProject) {
                            selectedProject = it
                            scope.launch { listPosition.scrollToItem(0) }
                        }
                    } else
                        key(detail.revision.revision) {
                            val file = detail.files.firstOrNull { it.path == state.path }
                            val latest =
                                state.revisions.firstOrNull {
                                    it.projectId == detail.revision.projectId &&
                                        it.kind == detail.revision.kind
                                }
                            if (
                                !detail.latest &&
                                    latest != null &&
                                    latest.revision != detail.revision.revision
                            ) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Text(
                                        "Révision antérieure",
                                        Modifier.weight(1f),
                                        style = MaterialTheme.typography.labelLarge,
                                    )
                                    TextButton(
                                        { state.open(latest) },
                                        enabled = !state.busy && state.anchor == null,
                                    ) {
                                        Text("Ouvrir la dernière")
                                    }
                                }
                            } else if (!detail.current && detail.revision.available) {
                                ReviewWarning(
                                    if (detail.revision.status == "partial")
                                        "Capture en cours. Le diff peut encore changer."
                                    else "Capture incomplète. Le guide et l’envoi sont désactivés."
                                )
                            }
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
                            val showNotes = detail.revision.available || detail.drafts.isNotEmpty()
                            if (showNotes || state.notes) HorizontalDivider()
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
                            } else if (showNotes) {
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

private val ReviewRevision.comparison: String
    get() =
        when (kind) {
            "turn" -> "Tour"
            "local" -> "Modifications locales"
            "branch" -> "Branche"
            "commit" -> "Commit"
            else -> kind
        }

private val ReviewRevision.available: Boolean
    get() = base != null && head != null

private const val OPENED_NOTICE =
    "Opened during this turn. Compared against the initial checkout commit."
private const val EXCLUDED_NOTICE = "Unchanged upstream imports excluded."

private val ReviewRevision.summary: String
    get() {
        if (!available) return if (status == "partial") "Capture en cours" else "Indisponible"
        val files = if (count == 1) "1 fichier" else "$count fichiers"
        if (warnings.any { it != OPENED_NOTICE && it != EXCLUDED_NOTICE }) {
            return if (count == 0) "Vérification requise" else "$files · Vérification requise"
        }
        return if (count == 0) "Aucun changement détecté" else files
    }

private fun ReviewRevision.comparisonLabel(choices: List<ReviewRevision>): String {
    val attempts = choices.filter { it.kind == kind }
    if (attempts.size < 2) return comparison
    val index = attempts.indexOfFirst { it.revision == revision }
    return "$comparison · Tentative ${attempts.size - index}"
}

private val ReviewRevision.time: String
    get() = runCatching { date(Instant.parse(createdAt).toEpochMilli()) }.getOrDefault(createdAt)

private val ReviewRevision.turnStatus: String
    get() =
        when (status) {
            "partial",
            "running" -> "En cours"
            "queued",
            "waiting" -> "En attente"
            "failed" -> "Tour en échec"
            "cancelled" -> "Tour arrêté"
            "interrupted" -> "Tour interrompu"
            "completed",
            "succeeded" -> "Tour terminé"
            else -> status
        }

private fun reviewWarning(text: String): String =
    when (text) {
        "Review unavailable. Check the checkout, local Git objects and capture limits.",
        "Capture unavailable. A local Git checkout and Python 3 are required.",
        "This comparison could not be verified during capture." ->
            "Cairn n’a pas pu enregistrer cette comparaison Git. Actualiser recharge les captures existantes."
        "Combined review output limit reached for this turn." ->
            "Les comparaisons de ce tour dépassent la limite de taille."
        "The initial checkout could not be verified." ->
            "L’état initial du dépôt n’a pas pu être vérifié."
        "Final comparison unavailable. Showing an earlier sample." ->
            "La capture finale a échoué. Le diff affiché provient d’une capture précédente."
        "Final comparison unavailable. Any displayed patch is an earlier sample." ->
            "La capture finale a échoué. Tout diff visible provient d’une capture précédente."
        "File list truncated at the review size limit." ->
            "La liste des fichiers dépasse la limite de taille et a été tronquée."
        "Import history is incomplete. Some changes may be imports." ->
            "Historique incomplet. Certains changements peuvent provenir d’autres branches."
        "The index contains unresolved conflicts." -> "Des conflits restent à résoudre."
        "Too many paths or too much Git listing data for a review." ->
            "La liste des fichiers du dépôt dépasse la limite de capture."
        "Review capture exceeded the time limit." -> "Le délai de capture est dépassé."
        "Some sparse, unreadable or oversized paths were omitted." ->
            "Certains fichiers absents, illisibles ou trop volumineux ont été ignorés."
        "Some paths could not be read at turn start." ->
            "Certains fichiers étaient illisibles au début du tour."
        "Turn baseline missing or unverifiable. No turn comparison is available." ->
            "L’état initial du dépôt est introuvable. Essayez une autre comparaison."
        "Origin branch or unique merge base unavailable locally. Check shallow history." ->
            "La branche distante ou l’ancêtre commun manque dans l’historique local."
        "First parent unavailable locally. This may be a root or a shallow checkout." ->
            "Le commit parent manque dans l’historique local."
        "Some patches are truncated or unavailable. Counts may be incomplete." ->
            "Certains diffs sont tronqués ou indisponibles. Les totaux peuvent être incomplets."
        "No verified turn comparison has arrived." -> "Aucune comparaison vérifiée pour ce tour."
        "Commit identifiers were redacted." -> "Les identifiants des commits ont été masqués."
        "Files with private or redacted paths were omitted." ->
            "Les fichiers dont le chemin est privé ou masqué ont été ignorés."
        "Some capture warnings were omitted after redaction." ->
            "Certains avertissements ont été masqués."
        "Some filenames are not valid UTF-8 and were omitted." ->
            "Certains noms de fichiers ne sont pas en UTF-8 et ont été ignorés."
        "Some unsupported filenames or paths over 256 bytes were omitted." ->
            "Certains noms non pris en charge ou chemins de plus de 256 octets ont été ignorés."
        "Submodules show recorded Git pointers only. Nested checkouts are not inspected." ->
            "Seuls les pointeurs Git des sous-modules sont affichés. Leur contenu n’est pas analysé."
        "External filters were not run. Their checkout changes may appear in the patch." ->
            "Les filtres externes n’ont pas été exécutés. Leurs effets peuvent apparaître dans le diff."
        "Files with unsupported or invalid working-tree encodings were omitted." ->
            "Les fichiers dont l’encodage est invalide ou non pris en charge ont été ignorés."
        "Git attributes unavailable. File contents omitted." ->
            "Attributs Git indisponibles. Le contenu des fichiers a été ignoré."
        "Git cannot verify historical attributes. Affected file contents omitted." ->
            "Git ne peut pas vérifier les anciens attributs. Le contenu des fichiers concernés a été ignoré."
        "Some inherited rebase changes could not be verified and may include replayed work." ->
            "Certains changements non vérifiés peuvent provenir de commits rejoués."
        "Reset checkout could not be verified. Comparing with the original baseline." ->
            "Réinitialisation du dépôt non vérifiée. Comparaison avec l’état initial."
        "Kept changes from incoming commits whose origin could not be verified." ->
            "Les changements des commits entrants d’origine incertaine ont été conservés."
        "Mixed edits and conflict resolutions may include upstream lines." ->
            "Les modifications et les résolutions de conflits peuvent inclure des lignes importées."
        "Rebase in progress. Files may be absent until later commits replay." ->
            "Rebasage en cours. Certains fichiers peuvent manquer temporairement."
        "The turn began with unresolved conflicts." ->
            "Des conflits étaient déjà présents au début du tour."
        "Ignore rules changed. Some untracked files may predate the turn." ->
            "Les règles d’exclusion ont changé. Certains fichiers non suivis peuvent dater d’avant le tour."
        "Some previously untracked paths are now ignored or inaccessible." ->
            "Certains fichiers non suivis sont désormais ignorés ou inaccessibles."
        OPENED_NOTICE -> "Dépôt ouvert pendant le tour. Comparaison avec le commit initial."
        EXCLUDED_NOTICE -> "Les changements importés sans modification sont exclus."
        else -> text
    }

@Composable
private fun ReviewRevisions(
    state: CodeReviewState,
    prompts: Map<String, String>,
    position: LazyListState,
    selected: String?,
    select: (String?) -> Unit,
) {
    val projects = remember(state.revisions) { state.revisions.distinctBy { it.projectId } }
    val projectLabels =
        remember(projects) {
            val counts = projects.groupingBy { it.projectName }.eachCount()
            projects.associate { project ->
                val name = project.projectName
                val label = if (counts[name] == 1) name else "$name · ${project.projectId.take(8)}"
                project.projectId to label
            }
        }
    val projectId = selected?.takeIf { id -> projects.any { it.projectId == id } }
    val turns =
        remember(state.revisions, projectId) {
            state.revisions
                .filter { projectId == null || it.projectId == projectId }
                .groupBy { it.projectId to it.turnId }
                .values
                .map { group ->
                    group.firstOrNull { it.kind == "turn" } ?: group.first()
                }
        }
    val latest = remember(turns) { turns.distinctBy { it.projectId }.map { it.revision }.toSet() }
    if (projects.size > 1) {
        LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            item { FilterChip(projectId == null, { select(null) }, { Text("Tous les dépôts") }) }
            items(projects, key = { it.projectId }) { project ->
                FilterChip(
                    projectId == project.projectId,
                    { select(project.projectId) },
                    { Text(projectLabels.getValue(project.projectId)) },
                )
            }
        }
    }
    LazyColumn(state = position, modifier = Modifier.testTag("review-turns")) {
        if (state.revisions.isEmpty() && !state.busy && state.error == null) {
            item { Text("Aucune révision disponible.", Modifier.padding(vertical = 16.dp)) }
        }
        items(turns, key = { it.revision }) { revision ->
            val prompt = prompts[revision.turnId]?.takeIf { it.isNotBlank() }
            val project = projectLabels.getValue(revision.projectId)
            Row(
                Modifier.fillMaxWidth()
                    .clickable(enabled = !state.busy, role = Role.Button) { state.open(revision) }
                    .padding(vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            if (prompt == null) "${revision.turnId.take(8)} · ${revision.time}"
                            else "$project · ${revision.time}",
                            modifier = Modifier.weight(1f, fill = false),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (revision.revision in latest)
                            Text(
                                "Dernier tour",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.primary,
                            )
                    }
                    Text(
                        prompt ?: "$project · ${revision.comparison}",
                        style = MaterialTheme.typography.titleSmall,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        revision.summary +
                            if (
                                revision.status == "completed" ||
                                    (revision.status == "partial" && !revision.available)
                            )
                                ""
                            else " · ${revision.turnStatus}",
                        style = MaterialTheme.typography.labelMedium,
                        color =
                            if (revision.available && revision.count > 0)
                                MaterialTheme.colorScheme.primary
                            else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Icon(
                    CairnIcons.Right,
                    null,
                    Modifier.size(18.dp),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            HorizontalDivider()
        }
    }
}

@Composable
private fun ReviewComparison(state: CodeReviewState, revision: ReviewRevision) {
    val choices =
        state.revisions.filter {
            it.projectId == revision.projectId && it.turnId == revision.turnId
        }
    var expanded by remember { mutableStateOf(false) }
    Box {
        if (choices.size > 1) {
            TextButton({ expanded = true }, enabled = !state.busy) {
                Text(revision.comparisonLabel(choices))
                Icon(CairnIcons.Down, "Choisir la comparaison", Modifier.size(18.dp))
            }
            DropdownMenu(expanded, { expanded = false }) {
                choices.forEach { item ->
                    DropdownMenuItem(
                        text = {
                            Column {
                                Text(item.comparisonLabel(choices))
                                Text(item.summary, style = MaterialTheme.typography.bodySmall)
                            }
                        },
                        trailingIcon = {
                            if (item.revision == revision.revision)
                                Icon(CairnIcons.Check, "Sélectionnée")
                        },
                        onClick = {
                            expanded = false
                            if (item.revision != revision.revision) state.open(item)
                        },
                    )
                }
            }
        } else Text(revision.comparison, style = MaterialTheme.typography.labelLarge)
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
                revision.projectName,
                Modifier.padding(top = 12.dp),
                style = MaterialTheme.typography.titleMedium,
            )
            prompt?.let { Text(it, maxLines = 2, overflow = TextOverflow.Ellipsis) }
            Text(
                "${revision.time} · ${revision.turnStatus}",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            ReviewComparison(state, revision)
            if (revision.head != null || revision.base != null) {
                Text(
                    "${revision.base?.take(12) ?: "—"} → ${revision.head?.take(12) ?: "—"}",
                    fontFamily = FontFamily.Monospace,
                )
            }
            if (detail.files.isEmpty()) {
                Text(
                    revision.summary,
                    Modifier.padding(vertical = 12.dp),
                    style = MaterialTheme.typography.titleMedium,
                )
            }
            if (revision.warnings.isNotEmpty()) {
                Text(
                    revision.warnings.joinToString(" ", transform = ::reviewWarning),
                    Modifier.padding(vertical = 6.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (detail.current) {
                TextButton(state::showGuide, enabled = !state.busy) { Text("Guide de revue") }
                state.guide?.let { Text(it, Modifier.padding(bottom = 12.dp)) }
            }
            if (detail.files.isEmpty()) return@item
            SearchField("Filtrer par chemin", filter) { state.filter = it }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    "$readCount / ${detail.files.size} fichiers lus",
                    Modifier.weight(1f),
                    color = MaterialTheme.colorScheme.primary,
                )
                FilterChip(
                    selected = unread,
                    onClick = { state.unreadOnly = !unread },
                    label = { Text("Non lus") },
                )
            }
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
