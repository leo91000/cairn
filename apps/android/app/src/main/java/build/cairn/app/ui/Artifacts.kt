@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import android.content.ClipData
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import android.widget.MediaController
import android.widget.VideoView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.FileProvider
import androidx.core.graphics.createBitmap
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.DeleteChatArtifactsInput
import build.cairn.contracts.TimelineContent
import java.io.DataInputStream
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal enum class ArtifactKind(val label: String) {
    IMAGES("Images"),
    DOCUMENTS("Documents"),
    CODE("Code"),
    OTHER("Autres"),
}

internal fun artifactKind(artifact: Deliverable): ArtifactKind =
    when (attachmentFamily(artifact.name, artifact.mediaType, artifact.kind)) {
        AttachmentFamily.IMAGE -> ArtifactKind.IMAGES
        AttachmentFamily.CODE -> ArtifactKind.CODE
        AttachmentFamily.PDF,
        AttachmentFamily.SHEET,
        AttachmentFamily.DOC,
        AttachmentFamily.SLIDES,
        AttachmentFamily.TEXT -> ArtifactKind.DOCUMENTS
        AttachmentFamily.ARCHIVE,
        AttachmentFamily.AUDIO,
        AttachmentFamily.VIDEO,
        AttachmentFamily.OTHER -> ArtifactKind.OTHER
    }

// Each card reads its own preview.
private const val SENT_SHOWN = 12

/** The files the reader sent with the messages of [timeline], newest first. */
internal fun sentAttachments(timeline: List<TimelineEntry>) =
    timeline
        .asReversed()
        .flatMap { (it.card?.content as? TimelineContent.A)?.attachments.orEmpty() }
        .distinctBy { it.id }

@Composable
fun ArtifactsPanel(
    vm: CairnViewModel,
    artifacts: List<Deliverable>,
    /** The files the reader sent, from the messages already loaded. */
    sent: List<build.cairn.contracts.ChatAttachment> = emptyList(),
    delete: (suspend (DeleteChatArtifactsInput) -> Unit)? = null,
) {
    var kind by rememberSaveable { mutableStateOf<ArtifactKind?>(null) }
    var allVersions by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    var opening by remember { mutableStateOf<Deliverable?>(null) }
    // The field leaves with the last artifact, and its filter with it.
    val term = if (artifacts.isEmpty()) "" else query.trim()
    var allSent by rememberSaveable { mutableStateOf(false) }
    val latest = latestArtifacts(artifacts)
    val chatId = artifacts.firstOrNull()?.chatId
    var selecting by remember(chatId, delete != null) { mutableStateOf(false) }
    var checked by remember(chatId) { mutableStateOf(emptySet<String>()) }
    // The live list can become empty before the disk cleanup response arrives.
    var pending by remember { mutableStateOf(emptyList<Deliverable>()) }
    val kinds = remember(latest) { latest.groupingBy(::artifactKind).eachCount() }
    val shownKind = kind?.takeIf { it in kinds }
    val groups =
        (if (allVersions && !selecting) artifacts else latest)
            .filter { shownKind == null || artifactKind(it) == shownKind }
            .filter {
                "${it.title} ${it.name} ${it.group}".contains(term, true)
            }
            .groupBy { it.group }
    // Deleting is final: it never takes a file the search or the filter hides.
    val selected = groups.values.flatten().filter { it.id in checked }

    Column(
        Modifier.fillMaxSize().padding(horizontal = 18.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (artifacts.isEmpty() && sent.isEmpty())
            Text(
                "Les fichiers publiés par l’agent apparaîtront ici.",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        else {
            LazyVerticalGrid(
                columns = GridCells.Adaptive(150.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                contentPadding = PaddingValues(bottom = 24.dp),
            ) {
                if (kinds.size > 1)
                    item(key = "kinds", span = { GridItemSpan(maxLineSpan) }) {
                        Row(
                            Modifier.fillMaxWidth()
                                .testTag("artifact-kinds")
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            SignalChip("Tous", shownKind == null) { kind = null }
                            ArtifactKind.entries.forEach { entry ->
                                val count = kinds[entry] ?: return@forEach
                                SignalChip(entry.label, shownKind == entry, count) { kind = entry }
                            }
                        }
                    }
                if (delete != null && artifacts.isNotEmpty())
                    item(key = "actions", span = { GridItemSpan(maxLineSpan) }) {
                        FlowRow(
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            TextButton(
                                onClick = {
                                    selecting = !selecting
                                    checked = emptySet()
                                }
                            ) {
                                Text(if (selecting) "Annuler" else "Sélectionner")
                            }
                            // Emptying takes every file, so it leaves while only some of them show.
                            if (selecting || (shownKind == null && term.isBlank()))
                                TextButton(
                                    enabled = !selecting || selected.isNotEmpty(),
                                    colors =
                                        ButtonDefaults.textButtonColors(
                                            contentColor = MaterialTheme.colorScheme.error
                                        ),
                                    onClick = { pending = if (selecting) selected else latest },
                                ) {
                                    Text(
                                        if (selecting) "Supprimer (${selected.size})"
                                        else "Vider les artifacts"
                                    )
                                }
                        }
                    }
                if (artifacts.isNotEmpty())
                    item(key = "search", span = { GridItemSpan(maxLineSpan) }) {
                        SearchField("Rechercher un fichier", query) { query = it }
                    }
                if (!selecting && artifacts.isNotEmpty())
                    item(key = "versions", span = { GridItemSpan(maxLineSpan) }) {
                        Toggle("Afficher toutes les versions", allVersions) { allVersions = it }
                    }
                groups.forEach { (group, entries) ->
                    if (group.isNotBlank())
                        item(span = { GridItemSpan(maxLineSpan) }) {
                            Text(group, style = MaterialTheme.typography.titleMedium)
                        }
                    items(entries, key = { it.id }) { artifact ->
                        val marked = artifact.id in checked
                        ArtifactTile(vm, artifact, if (selecting) marked else null) {
                            if (!selecting) opening = artifact
                            else
                                checked =
                                    if (marked) checked - artifact.id else checked + artifact.id
                        }
                    }
                }
                if (sent.isNotEmpty() && !selecting && shownKind == null && term.isBlank())
                    item(key = "sent", span = { GridItemSpan(maxLineSpan) }) {
                        Column {
                            SignalSection("Pièces jointes envoyées", sent.size)
                            // Images already fold into their own mosaic.
                            val (images, others) =
                                sent.partition { it.family == AttachmentFamily.IMAGE }
                            MessageAttachments(
                                vm,
                                images + if (allSent) others else others.take(SENT_SHOWN),
                                alignment = Alignment.Start,
                            )
                            if (!allSent && others.size > SENT_SHOWN)
                                TextButton({ allSent = true }) {
                                    Text("Tout afficher (${sent.size})")
                                }
                        }
                    }
            }
        }
    }
    opening?.let { item ->
        if (artifacts.any { it.id == item.id }) {
            ArtifactGallery(vm, groups.values.flatten(), item) { opening = null }
        }
    }
    if (pending.isNotEmpty() && delete != null) {
        ConfirmArtifactDeletion(pending, dismiss = { pending = emptyList() }) {
            delete(it)
            pending = emptyList()
            selecting = false
            checked = emptySet()
        }
    }
}

@Composable
private fun ConfirmArtifactDeletion(
    files: List<Deliverable>,
    dismiss: () -> Unit,
    delete: suspend (DeleteChatArtifactsInput) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<String?>(null) }
    AlertDialog(
        onDismissRequest = { if (!busy) dismiss() },
        title = {
            Text(
                if (files.size == 1) "Supprimer ce fichier ?"
                else "Supprimer ces ${files.size} fichiers ?"
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                files.singleOrNull()?.let {
                    Text(
                        it.title.ifBlank { it.name },
                        maxLines = 3,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    "Toutes les versions seront définitivement supprimées et les liens publics révoqués. La conversation sera conservée."
                )
                failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        dismissButton = { TextButton(enabled = !busy, onClick = dismiss) { Text("Annuler") } },
        confirmButton = {
            TextButton(
                enabled = !busy,
                onClick = {
                    busy = true
                    failure = null
                    scope.launch {
                        try {
                            delete(
                                DeleteChatArtifactsInput(
                                    chatId = files.first().chatId,
                                    latestArtifactIds = files.map { it.id },
                                )
                            )
                        } catch (e: kotlinx.coroutines.CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            failure = e.message ?: "Suppression impossible."
                        } finally {
                            busy = false
                        }
                    }
                },
            ) {
                Text(
                    if (busy) "Suppression…" else "Supprimer définitivement",
                    color = MaterialTheme.colorScheme.error,
                )
            }
        },
    )
}

/** What identifies a deliverable across its versions, as on the web. */
internal fun deliverableIdentity(artifact: Deliverable) =
    "${artifact.messageId.orEmpty()}:${artifact.key}"

@Composable
internal fun ArtifactStrip(
    vm: CairnViewModel,
    artifacts: List<Deliverable>,
    previousPublications: Set<String> = emptySet(),
) {
    val openArtifact = LocalArtifactLinks.current
    var opening by remember { mutableStateOf<Deliverable?>(null) }
    // Files that join the strip while it is shown arrive one after another; those it first shows,
    // and a new version replacing a card, are already in place.
    val clock = LocalArrivalClock.current
    val arrivals = remember(clock) { CascadeArrivals(clock) }
    val identities = remember(artifacts) { artifacts.map(::deliverableIdentity) }
    // Recorded before the strip composes its cards for this frame.
    val live = LocalLiveMoments.current
    SideEffect { arrivals.update(identities, live(), previousPublications) }
    // The transcript is a reader, not a file gallery. Keep every file accessible
    // in one compact rail; full previews, groups and versions remain in Files.
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val rowWidth = minOf(maxWidth, 280.dp)
        LazyRow(
            Modifier.testTag("conversation-files"),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            items(artifacts, key = { it.id }) { artifact ->
                val turn = remember(artifact.id) { arrivals.delayOf(deliverableIdentity(artifact)) }
                Surface(
                    onClick = {
                        if (!openArtifact("/api" + artifact.path())) opening = artifact
                    },
                    modifier =
                        Modifier.width(rowWidth).cascadeArrival(turn).testTag("conversation-file"),
                    color = MaterialTheme.colorScheme.background,
                    shape = RoundedCornerShape(8.dp),
                ) {
                    Column {
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        Row(
                            Modifier.fillMaxWidth().heightIn(min = 72.dp).padding(vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Box(
                                Modifier.size(44.dp)
                                    .clip(RoundedCornerShape(6.dp))
                                    .background(MaterialTheme.colorScheme.surface),
                                contentAlignment = Alignment.Center,
                            ) {
                                Icon(
                                    CairnIcons.File,
                                    null,
                                    Modifier.size(22.dp),
                                    tint = MaterialTheme.colorScheme.primary,
                                )
                                if (artifact.previewStatus == "ready")
                                    ArtifactThumbnail(vm, artifact)
                            }
                            Column(
                                Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(3.dp),
                            ) {
                                Text(
                                    artifact.title.ifBlank { artifact.name },
                                    style = MaterialTheme.typography.titleSmall,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    "${artifact.name.substringAfterLast('.', artifact.kind).uppercase()} · ${fileSize(artifact.size)}" +
                                        if (artifact.version > 1) " · v${artifact.version}" else "",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Icon(
                                CairnIcons.Right,
                                null,
                                Modifier.size(16.dp),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                    }
                }
            }
        }
    }
    opening?.let { artifact ->
        ArtifactGallery(vm, artifacts, artifact) { opening = null }
    }
}

@Composable
private fun ArtifactTile(
    vm: CairnViewModel,
    artifact: Deliverable,
    marked: Boolean?,
    open: () -> Unit,
) {
    Card(
        onClick = open,
        modifier = Modifier.fillMaxWidth().semantics { if (marked != null) selected = marked },
        shape = RoundedCornerShape(16.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.65f)),
        colors =
            CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
    ) {
        Box(
            Modifier.fillMaxWidth()
                .aspectRatio(1.6f)
                .background(MaterialTheme.colorScheme.surfaceVariant),
            contentAlignment = Alignment.Center,
        ) {
            if (artifact.previewStatus == "ready") ArtifactThumbnail(vm, artifact)
            else if (!artifact.excerpt.isNullOrBlank())
                Text(
                    artifact.excerpt.replace("**", "").replace("#", ""),
                    Modifier.padding(14.dp),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 5,
                    overflow = TextOverflow.Ellipsis,
                )
            else
                Icon(
                    if (artifact.kind in listOf("audio", "video")) Icons.Default.PlayArrow
                    else CairnIcons.File,
                    null,
                    Modifier.size(32.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
            if (marked != null)
                Surface(
                    Modifier.align(Alignment.TopStart).padding(6.dp),
                    shape = MaterialTheme.shapes.small,
                ) {
                    Checkbox(checked = marked, onCheckedChange = null)
                }
            if (artifact.version > 1)
                Surface(
                    Modifier.align(Alignment.TopEnd).padding(6.dp),
                    shape = MaterialTheme.shapes.small,
                ) {
                    Text(
                        "v${artifact.version}",
                        Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                        style = MaterialTheme.typography.labelSmall,
                    )
                }
        }
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                artifact.title.ifBlank { artifact.name },
                style = MaterialTheme.typography.titleSmall,
                maxLines = 2,
                minLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                "${artifact.name.substringAfterLast('.', artifact.kind).uppercase()} · ${fileSize(artifact.size)}",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** Freeze the browsing order for this opening, even if the conversation publishes new files. */
@Composable
internal fun ArtifactGallery(
    vm: CairnViewModel,
    artifacts: List<Deliverable>,
    initial: Deliverable,
    close: () -> Unit,
) {
    key(initial.id) {
        LaunchedEffect(initial.id) {
            Analytics.track("artifact_opened", mapOf("kind" to initial.kind))
        }
        val pages = remember {
            (if (artifacts.any { it.id == initial.id }) artifacts else artifacts + initial)
                .distinctBy { it.id }
        }
        val pager =
            rememberPagerState(initialPage = pages.indexOfFirst { it.id == initial.id }) {
                pages.size
            }
        val scope = rememberCoroutineScope()
        var zoomedId by remember { mutableStateOf<String?>(null) }
        var overview by rememberSaveable { mutableStateOf(false) }
        fun select(index: Int) {
            overview = false
            scope.launch { pager.scrollToPage(index) }
        }

        Dialog(
            onDismissRequest = { if (overview) overview = false else close() },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            if (overview) {
                Scaffold(
                    topBar = {
                        TopAppBar(
                            title = { Text("Fichiers (${pages.size})") },
                            navigationIcon = {
                                ActionIcon("Retour au fichier", CairnIcons.Left) {
                                    overview = false
                                }
                            },
                        )
                    }
                ) { padding ->
                    LazyVerticalGrid(
                        columns = GridCells.Adaptive(150.dp),
                        modifier = Modifier.fillMaxSize().padding(padding),
                        contentPadding = PaddingValues(16.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalArrangement = Arrangement.spacedBy(16.dp),
                    ) {
                        items(pages.size, key = { pages[it].id }) { index ->
                            ArtifactTile(vm, pages[index], null) { select(index) }
                        }
                    }
                }
                return@Dialog
            }
            HorizontalPager(
                state = pager,
                modifier =
                    Modifier.fillMaxSize()
                        .background(MaterialTheme.colorScheme.background)
                        .testTag("artifact-pager"),
                key = { pages[it].id },
                beyondViewportPageCount = 1,
                userScrollEnabled = pages.size > 1 && zoomedId != pages[pager.settledPage].id,
            ) { page ->
                val item = pages[page]
                val active = page == pager.settledPage
                Box(
                    Modifier.fillMaxSize()
                        .clipToBounds()
                        .testTag("artifact-page:${item.id}")
                        .semantics { selected = active }
                ) {
                    Box(
                        Modifier.fillMaxSize()
                            .focusProperties { canFocus = active }
                            .then(if (active) Modifier else Modifier.clearAndSetSemantics {})
                    ) {
                        FilePreviewPage(
                            vm,
                            item.path(),
                            item.name,
                            item.mediaType,
                            item.kind,
                            version = item.version,
                            artifact = item,
                            active = active,
                            previous =
                                if (page > 0)
                                    ({
                                        scope.launch { pager.animateScrollToPage(page - 1) }
                                        Unit
                                    })
                                else null,
                            next =
                                if (page < pages.lastIndex)
                                    ({
                                        scope.launch { pager.animateScrollToPage(page + 1) }
                                        Unit
                                    })
                                else null,
                            position = "${page + 1} / ${pages.size}",
                            browse = { overview = true },
                            thumbnails = {
                                if (active && pages.size > 1)
                                    PreviewStrip(vm, pages, page, ::select)
                            },
                            zoomChanged = { zoomed ->
                                if (zoomed) zoomedId = item.id
                                else if (zoomedId == item.id) zoomedId = null
                            },
                            close = close,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun PreviewStrip(
    vm: CairnViewModel,
    pages: List<Deliverable>,
    page: Int,
    select: (Int) -> Unit,
) {
    val state = rememberLazyListState((page - 1).coerceAtLeast(0))
    LazyRow(
        state = state,
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
    ) {
        items(pages.size, key = { pages[it].id }) { index ->
            val file = pages[index]
            Surface(
                onClick = { select(index) },
                shape = MaterialTheme.shapes.small,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                border =
                    if (index == page) BorderStroke(2.dp, MaterialTheme.colorScheme.primary)
                    else null,
                modifier =
                    Modifier.size(52.dp, 48.dp).semantics {
                        contentDescription = "Afficher ${file.title.ifBlank { file.name }}"
                        selected = index == page
                    },
            ) {
                Box(Modifier.padding(4.dp), contentAlignment = Alignment.Center) {
                    if (file.previewStatus == "ready") ArtifactThumbnail(vm, file)
                    else
                        Text(
                            file.name.substringAfterLast('.', file.kind).uppercase(),
                            style = MaterialTheme.typography.labelSmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                }
            }
        }
    }
}

@Composable
internal fun FilePreview(
    vm: CairnViewModel,
    path: String,
    name: String,
    mime: String,
    kind: String,
    localPath: String? = null,
    close: () -> Unit,
) {
    Dialog(
        onDismissRequest = close,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        FilePreviewPage(vm, path, name, mime, kind, localPath, close = close)
    }
}

private data class FilePreviewError(val message: String, val action: String? = null)

@Composable
private fun FilePreviewPage(
    vm: CairnViewModel,
    path: String,
    name: String,
    mime: String,
    kind: String,
    localPath: String? = null,
    previous: (() -> Unit)? = null,
    next: (() -> Unit)? = null,
    version: Long? = null,
    artifact: Deliverable? = null,
    active: Boolean = true,
    position: String? = null,
    browse: (() -> Unit)? = null,
    thumbnails: @Composable () -> Unit = {},
    zoomChanged: (Boolean) -> Unit = {},
    close: () -> Unit,
) {
    var sharing by remember { mutableStateOf(false) }
    if (sharing && artifact != null) ArtifactSharingDialog(vm, artifact) { sharing = false }
    var file by remember(path, localPath) { mutableStateOf<File?>(null) }
    var error by remember(path, localPath) { mutableStateOf<FilePreviewError?>(null) }
    var retry by remember { mutableIntStateOf(0) }
    val context = LocalContext.current
    val save =
        rememberLauncherForActivityResult(
            ActivityResultContracts.CreateDocument(mime.ifBlank { "application/octet-stream" })
        ) { uri ->
            if (uri != null && file != null) vm.perform { files.save(file!!, uri) }
        }
    val load =
        active ||
            (artifact != null &&
                artifact.size in 1..10L * 1024 * 1024 &&
                kind !in listOf("video", "audio") &&
                !mime.startsWith("video/") &&
                !mime.startsWith("audio/"))
    LaunchedEffect(path, localPath, retry, load) {
        if (!load || file != null) return@LaunchedEffect
        error = null
        try {
            file = localPath?.let { File(it) } ?: vm.files.fetch(vm.api, path, name)
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            error = FilePreviewError(e.message ?: "Impossible de charger le fichier.")
        }
    }
    fun launch(action: String) {
        val current = file ?: return
        error = null
        try {
            val uri =
                FileProvider.getUriForFile(context, "${context.packageName}.files", current, name)
            val intent = Intent(action).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            intent.clipData = ClipData.newRawUri(name, uri)
            if (action == Intent.ACTION_SEND) {
                intent.type = mime
                intent.putExtra(Intent.EXTRA_STREAM, uri)
                intent.putExtra(Intent.EXTRA_TITLE, name)
            } else {
                val type =
                    if (name.endsWith(".apk", ignoreCase = true))
                        "application/vnd.android.package-archive"
                    else mime
                intent.setDataAndType(uri, type)
            }
            context.startActivity(Intent.createChooser(intent, name))
        } catch (e: Exception) {
            error =
                FilePreviewError(
                    "Aucune application ne peut ouvrir ce fichier : ${e.message}",
                    action,
                )
        }
    }
    // Read once at this scope so the toolbar and body receive the same loading state,
    // including when the pager precomposes a page before its download finishes.
    val currentFile = file
    var immersive by remember(path, active) { mutableStateOf(false) }
    val media = kind in listOf("image", "video", "audio")
    MaterialTheme(colorScheme = if (media) CairnDarkColors else MaterialTheme.colorScheme) {
        Scaffold(
            bottomBar = {
                if (!immersive && (previous != null || next != null))
                    Row(
                        Modifier.fillMaxWidth().navigationBarsPadding(),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        ActionIcon("Précédent", CairnIcons.Left, previous != null) {
                            previous?.invoke()
                        }
                        Box(Modifier.weight(1f)) { thumbnails() }
                        ActionIcon("Suivant", CairnIcons.Right, next != null) { next?.invoke() }
                    }
            },
            topBar = {
                if (!immersive)
                    TopAppBar(
                        title = {
                            Column {
                                Text(
                                    name,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.titleMedium,
                                )
                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    if (position != null)
                                        Text(position, style = MaterialTheme.typography.labelSmall)
                                    if (version != null)
                                        Text(
                                            "Version $version",
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            style = MaterialTheme.typography.labelSmall,
                                        )
                                }
                            }
                        },
                        actions = {
                            if (browse != null)
                                ActionIcon("Tous les fichiers", CairnIcons.Grid, onClick = browse)
                            if (artifact != null)
                                ActionIcon("Lien public", Icons.Default.Share) { sharing = true }
                            ActionIcon("Enregistrer", CairnIcons.Download, currentFile != null) {
                                save.launch(name)
                            }
                            Box {
                                var menu by remember { mutableStateOf(false) }
                                ActionIcon("Options du fichier", Icons.Default.MoreVert) {
                                    menu = true
                                }
                                DropdownMenu(menu, { menu = false }) {
                                    DropdownMenuItem(
                                        text = { Text("Partager") },
                                        enabled = currentFile != null,
                                        onClick = {
                                            menu = false
                                            launch(Intent.ACTION_SEND)
                                        },
                                    )
                                    DropdownMenuItem(
                                        text = {
                                            Text(
                                                if (name.endsWith(".apk", ignoreCase = true))
                                                    "Installer l’APK"
                                                else "Ouvrir avec"
                                            )
                                        },
                                        enabled = currentFile != null,
                                        onClick = {
                                            menu = false
                                            launch(Intent.ACTION_VIEW)
                                        },
                                    )
                                }
                            }
                        },
                        navigationIcon = {
                            IconButton(onClick = close) {
                                Icon(Icons.AutoMirrored.Filled.ArrowBack, "Fermer le fichier")
                            }
                        },
                    )
            },
        ) { padding ->
            Column(Modifier.fillMaxSize().padding(padding)) {
                error?.let { failure ->
                    Text(
                        failure.message,
                        Modifier.padding(16.dp),
                        color = MaterialTheme.colorScheme.error,
                    )
                    TextButton(
                        onClick = {
                            if (failure.action == null) retry++ else launch(failure.action)
                        }
                    ) {
                        Text("Réessayer")
                    }
                }
                currentFile?.let { current ->
                    FileContent(
                        current,
                        name,
                        mime,
                        kind,
                        active,
                        zoomChanged,
                        ImageActions(immersive, { immersive = !immersive }, close),
                        runPages = artifact != null,
                    )
                }
                    ?: if (error == null)
                        Box(
                            Modifier.fillMaxSize(),
                            contentAlignment = androidx.compose.ui.Alignment.Center,
                        ) {
                            if (load) CircularProgressIndicator()
                            else
                                Text(
                                    "Aperçu au relâchement",
                                    style = MaterialTheme.typography.labelMedium,
                                )
                        }
                    else Unit
            }
        }
    }
}

internal data class ImageActions(
    val immersive: Boolean,
    val toggle: () -> Unit,
    val dismiss: () -> Unit,
)

private const val SOURCE_BYTES = 1024 * 1024
private const val MARKDOWN_BYTES = 2 * 1024 * 1024
private const val HTML_BYTES = 25 * 1024 * 1024

// Markdown's limit is in bytes. Inspect the first excluded byte so an excerpt
// never ends in the middle of a UTF-8 sequence.
internal fun readMarkdownPreview(file: File): String {
    val size = file.length()
    val bytes = ByteArray(minOf(size, MARKDOWN_BYTES + 1L).toInt())
    DataInputStream(file.inputStream()).use { it.readFully(bytes) }
    if (size <= MARKDOWN_BYTES) return bytes.decodeToString()

    var end = MARKDOWN_BYTES
    while (end > 0 && (bytes[end].toInt() and 0xC0) == 0x80) end--
    return bytes.decodeToString(endIndex = end)
}

// Keep the original character budget for attachments and source excerpts. A byte
// cut could split a UTF-8 character or shorten an existing non-ASCII preview.
internal fun readTextExcerpt(file: File, maxChars: Int): String =
    file.bufferedReader().use { reader ->
        val chars = CharArray(maxChars)
        var count = 0
        while (count < chars.size) {
            val read = reader.read(chars, count, chars.size - count)
            if (read < 0) break
            count += read
        }
        if (count > 0 && chars[count - 1].isHighSurrogate()) count--
        String(chars, 0, count)
    }

/** The body of a downloaded file: native image, PDF and media views, text, tables and pages. */
@Composable
internal fun FileContent(
    current: File,
    name: String,
    mime: String,
    kind: String,
    active: Boolean,
    zoomChanged: (Boolean) -> Unit,
    actions: ImageActions? = null,
    // Only published deliverables run their HTML scripts; attachments stay inert.
    runPages: Boolean = false,
) {
    val extension = name.substringAfterLast('.', "").lowercase()
    when {
        mime == "image/svg+xml" || (mime == "image/gif" && active) -> {
            var document by remember(current, mime) { mutableStateOf<EmbeddedImage?>(null) }
            var unavailable by remember(current, mime) { mutableStateOf(false) }
            LaunchedEffect(current, mime) {
                try {
                    document =
                        withContext(Dispatchers.IO) {
                            val limit = if (mime == "image/gif") 20L else 4L
                            if (current.length() <= limit * 1024 * 1024)
                                embeddedImage(current.readBytes(), mime)
                            else EmbeddedImage("", null)
                        }
                } catch (_: IOException) {
                    unavailable = true
                }
            }
            if (unavailable)
                Text("Aperçu indisponible. Rouvrez le fichier.", Modifier.padding(20.dp))
            document?.let { preview ->
                if (preview.html.isEmpty() && mime == "image/gif")
                    Column(Modifier.fillMaxSize()) {
                        Box(Modifier.weight(1f)) {
                            NativeImage(current, name, active, zoomChanged, actions)
                        }
                        Text(
                            "Aperçu fixe : l’animation est limitée aux GIF de 20 Mo maximum.",
                            Modifier.padding(horizontal = 20.dp, vertical = 12.dp),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                else if (preview.html.isEmpty())
                    Page {
                        Text("Image trop volumineuse pour un aperçu. Enregistrez-la pour l’ouvrir.")
                    }
                else
                    InertWebPage(
                        preview.html,
                        name,
                        onInterrupted = {
                            if (actions?.immersive == true) actions.toggle()
                        },
                    ) { image ->
                        ZoomableImage(
                            active,
                            zoomChanged,
                            preview.aspect,
                            actions,
                            preview.cssWidth,
                            image,
                        )
                    }
            }
        }
        kind == "image" || mime.startsWith("image/") ->
            NativeImage(current, name, active, zoomChanged, actions)
        kind == "pdf" || mime == "application/pdf" -> NativePdf(current, active, zoomChanged)
        kind in listOf("video", "audio") ||
            mime.startsWith("video/") ||
            mime.startsWith("audio/") ->
            NativeMedia(
                current,
                active,
                if (kind == "audio" || mime.startsWith("audio/")) name else null,
            )
        kind in listOf("markdown", "code") ||
            mime.startsWith("text/") ||
            mime == "application/json" -> {
            val page = kind == "code" && extension in listOf("html", "htm")
            if (page && !active) return
            val markdown = kind == "markdown" || mime.contains("markdown")
            val publishedMarkdown = runPages && kind == "markdown"
            val textLimit = if (publishedMarkdown) MARKDOWN_BYTES else SOURCE_BYTES
            val pageLimit = if (runPages) HTML_BYTES else SOURCE_BYTES
            val size = remember(current) { current.length() }
            val truncated = size > textLimit
            var loaded by remember(current, textLimit) { mutableStateOf<String?>(null) }
            var unavailable by remember(current, textLimit) { mutableStateOf(false) }
            LaunchedEffect(current, textLimit) {
                // Keep only the excerpt in memory. Interactive pages stream from the cached file.
                loaded =
                    try {
                        withContext(Dispatchers.IO) {
                            if (publishedMarkdown) readMarkdownPreview(current)
                            else
                                readTextExcerpt(current, minOf(size, SOURCE_BYTES.toLong()).toInt())
                        }
                    } catch (_: IOException) {
                        unavailable = true
                        null
                    }
            }
            if (unavailable)
                Text("Aperçu indisponible. Rouvrez le fichier.", Modifier.padding(20.dp))
            val text = loaded ?: return
            val table = kind == "code" && extension in listOf("csv", "tsv")
            var source by remember(current) { mutableStateOf(false) }
            Column(Modifier.fillMaxSize()) {
                if (page || table)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        FilterChip(
                            selected = source,
                            onClick = { source = !source },
                            label = { Text("Source") },
                            modifier = Modifier.padding(horizontal = 20.dp),
                        )
                        if (page && source && text.length <= DOCUMENT_COPY_LIMIT && !truncated)
                            CopyButton("Copier la source", text, sensitive = true)
                    }
                if (page && !source) {
                    if (size > pageLimit)
                        Text(
                            "Page trop volumineuse pour un aperçu (maximum ${fileSize(pageLimit.toLong())}). Consultez la source ou enregistrez le fichier.",
                            Modifier.padding(20.dp),
                        )
                    else InertWebPage(text, name, interactive = runPages, pageFile = current)
                } else if (page) {
                    val chunks = remember(text) { htmlSourceChunks(text) }
                    if (truncated)
                        Text(
                            "Aperçu limité à ${fileSize(textLimit.toLong())}. Enregistrez le fichier pour lire la suite.",
                            Modifier.padding(horizontal = 20.dp),
                        )
                    else if (text.length > DOCUMENT_COPY_LIMIT)
                        Text(
                            "Enregistrez le fichier pour copier toute la source.",
                            Modifier.padding(horizontal = 20.dp),
                        )
                    SelectionContainer {
                        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(20.dp)) {
                            items(chunks) { chunk ->
                                Text(
                                    chunk,
                                    fontFamily = FontFamily.Monospace,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                        }
                    }
                } else
                    Page {
                        if (table && !source)
                            DelimitedTable(
                                remember(text) {
                                    parseDelimited(
                                        text,
                                        if (extension == "tsv") '\t' else ',',
                                    )
                                }
                            )
                        else if (markdown) Markdown(text)
                        else if (mime == "application/json" || name.endsWith(".json", true)) {
                            if (text.length <= 500_000) ResultContent(text)
                            else
                                Text(
                                    "Fichier volumineux : consultez la source ou enregistrez-le pour lire la suite."
                                )
                            Disclosure("Voir la source JSON") { Code(text) }
                        } else Code(text)
                        if (truncated)
                            Text(
                                "Aperçu limité à ${fileSize(textLimit.toLong())}. Enregistrez le fichier pour lire la suite."
                            )
                    }
            }
        }
        else ->
            Page {
                Text("${fileSize(current.length())} · $mime")
                Text("Enregistrez ce fichier ou ouvrez-le dans une application compatible.")
            }
    }
}

@Composable
private fun NativeImage(
    file: File,
    description: String,
    active: Boolean,
    zoomChanged: (Boolean) -> Unit,
    actions: ImageActions? = null,
) {
    var bitmap by remember(file) { mutableStateOf<Bitmap?>(null) }
    var failed by remember(file) { mutableStateOf(false) }
    LaunchedEffect(file) {
        bitmap = withContext(Dispatchers.IO) { decodeSampled(file, 2048) }
        failed = bitmap == null
    }
    bitmap?.let {
        ZoomableImage(active, zoomChanged, it.width.toFloat() / it.height, actions) { modifier ->
            Image(it.asImageBitmap(), description, modifier)
        }
    }
    if (failed)
        Text(
            "Aperçu indisponible. Vous pouvez ouvrir l’image dans une autre application.",
            Modifier.padding(20.dp),
        )
}

@Composable
private fun NativePdf(file: File, active: Boolean, zoomChanged: (Boolean) -> Unit) {
    val pageState = rememberSaveable(file) { mutableIntStateOf(0) }
    val page = pageState.intValue
    var total by remember(file) { mutableIntStateOf(0) }
    var bitmap by remember(file, page) { mutableStateOf<Bitmap?>(null) }
    var error by remember(file, page) { mutableStateOf<String?>(null) }
    LaunchedEffect(file, page) {
        try {
            val result =
                withContext(Dispatchers.IO) {
                    ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use {
                        descriptor ->
                        PdfRenderer(descriptor).use { pdf ->
                            pdf.openPage(page.coerceIn(0, pdf.pageCount - 1)).use { content ->
                                val width = 1200
                                val image =
                                    createBitmap(
                                        width,
                                        (width.toLong() * content.height / content.width)
                                            .coerceIn(1, 4000)
                                            .toInt(),
                                        Bitmap.Config.ARGB_8888,
                                    )
                                image.eraseColor(android.graphics.Color.WHITE)
                                content.render(
                                    image,
                                    null,
                                    null,
                                    PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY,
                                )
                                pdf.pageCount to image
                            }
                        }
                    }
                }
            total = result.first
            bitmap = result.second
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            error = e.message ?: "Fichier invalide"
        }
    }
    Column {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
            TextButton(onClick = { pageState.intValue = page - 1 }, enabled = page > 0) {
                Text("Précédente")
            }
            Text("${page + 1} / $total", Modifier.padding(12.dp))
            TextButton(onClick = { pageState.intValue = page + 1 }, enabled = page + 1 < total) {
                Text("Suivante")
            }
        }
        bitmap?.let {
            key(it) {
                ZoomableImage(active, zoomChanged, it.width.toFloat() / it.height) { modifier ->
                    Image(it.asImageBitmap(), "Page ${page + 1}", modifier)
                }
            }
        }
        error?.let { Text("Aperçu PDF indisponible : $it", Modifier.padding(16.dp)) }
    }
}

@Composable
private fun NativeMedia(file: File, active: Boolean, audioTitle: String?) {
    var video by remember { mutableStateOf<VideoView?>(null) }
    var controller by remember { mutableStateOf<MediaController?>(null) }
    if (!active) {
        Box(Modifier.fillMaxWidth().height(320.dp), contentAlignment = Alignment.Center) {
            Icon(Icons.Default.PlayArrow, "Aperçu multimédia", Modifier.size(48.dp))
        }
        return
    }
    val container = Modifier.fillMaxSize()
    Column(
        if (audioTitle != null) container.verticalScroll(rememberScrollState()) else container,
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        if (audioTitle != null) {
            Icon(
                CairnIcons.Play,
                null,
                Modifier.size(56.dp),
                tint = MaterialTheme.colorScheme.primary,
            )
            Text(
                audioTitle,
                Modifier.padding(16.dp),
                style = MaterialTheme.typography.titleMedium,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(fileSize(file.length()), style = MaterialTheme.typography.labelMedium)
        }
        AndroidView(
            factory = { context ->
                VideoView(context).apply {
                    video = this
                    setVideoPath(file.path)
                    val player = this
                    controller = MediaController(context).apply { setAnchorView(player) }
                    setMediaController(controller)
                    setOnPreparedListener { seekTo(1) }
                }
            },
            modifier =
                if (audioTitle == null) Modifier.fillMaxWidth().weight(1f)
                else Modifier.fillMaxWidth().height(1.dp),
        )
        TextButton(
            onClick = {
                video?.start()
                controller?.show()
            }
        ) {
            Text("Lire")
        }
    }
    DisposableEffect(file) { onDispose { video?.stopPlayback() } }
}

@Composable
private fun ArtifactThumbnail(vm: CairnViewModel, artifact: Deliverable) {
    var bitmap by remember(artifact.id) { mutableStateOf<Bitmap?>(null) }
    LaunchedEffect(artifact.id) {
        try {
            val file =
                vm.files.fetch(
                    vm.api,
                    artifact.path(preview = true),
                    "preview.png",
                    10L * 1024 * 1024,
                )
            bitmap = withContext(Dispatchers.IO) { decodeSampledBitmap(file, 512) }
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (_: Exception) {
            /* The file remains accessible when a preview is unavailable. */
        }
    }
    bitmap?.let {
        Image(it.asImageBitmap(), artifact.title, Modifier.fillMaxSize())
    }
}

internal val LocalArtifactLinks = staticCompositionLocalOf<(String) -> Boolean> { { false } }

@Composable
internal fun ArtifactLinkHost(
    vm: CairnViewModel,
    artifacts: List<Deliverable>,
    content: @Composable () -> Unit,
) {
    var opening by remember { mutableStateOf<Deliverable?>(null) }
    var openingFiles by remember { mutableStateOf(emptyList<Deliverable>()) }
    var pending by remember { mutableStateOf<String?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(pending) {
        val path = pending ?: return@LaunchedEffect
        try {
            val files = vm.api.get<List<Deliverable>>(path.substringBeforeLast('/'))
            openingFiles = latestArtifacts(files)
            opening = files.find { it.path().substringBefore('?') == path }
            if (opening == null)
                failure = "Ce fichier n’est plus disponible. Il a pu être supprimé."
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            failure = e.message ?: "Impossible d’ouvrir ce fichier."
        } finally {
            if (pending == path) pending = null
        }
    }
    CompositionLocalProvider(
        LocalArtifactLinks provides
            { link ->
                val item = artifactForLink(link, vm.api.origin, artifacts, vm.api.installationId)
                val path = artifactPathForLink(link, vm.api.origin, vm.api.installationId)
                if (path == null) false
                else {
                    failure = null
                    if (item != null) {
                        pending = null
                        openingFiles = latestArtifacts(artifacts)
                        opening = item
                    } else {
                        opening = null
                        pending = path
                    }
                    true
                }
            }
    ) {
        content()
        if (pending != null || failure != null) {
            AlertDialog(
                onDismissRequest = {
                    pending = null
                    failure = null
                },
                title = {
                    Text(if (failure == null) "Ouverture du fichier…" else "Fichier indisponible")
                },
                text = {
                    if (failure != null) Text(failure!!)
                    else LinearProgressIndicator(Modifier.fillMaxWidth())
                },
                confirmButton = {
                    TextButton(
                        onClick = {
                            pending = null
                            failure = null
                        }
                    ) {
                        Text("Fermer")
                    }
                },
            )
        }
        opening?.let { item ->
            ArtifactGallery(vm, openingFiles, item) { opening = null }
        }
    }
}
