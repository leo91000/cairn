@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.graphics.pdf.PdfDocument
import android.text.Layout
import android.text.StaticLayout
import android.text.TextPaint
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.viewModelScope
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.ReplyDrafts
import kotlinx.coroutines.*
import kotlinx.serialization.json.*

internal class ReplyHistory {
    private val undo = mutableStateListOf<JsonObject>()
    private val redo = mutableStateListOf<JsonObject>()
    val copies = mutableStateListOf<Pair<String, JsonObject>>()
    var selection by mutableStateOf("")
    private var reference by mutableStateOf("")

    /** The selected row, point or range while its question is offered; the workspace anchor. */
    val anchor
        get() = if (selection.isEmpty()) "" else reference

    fun select(text: String, reference: String) {
        selection = text
        this.reference = reference
    }

    val canUndo
        get() = undo.isNotEmpty()

    val canRedo
        get() = redo.isNotEmpty()

    fun push(value: JsonObject) {
        undo.add(value)
        if (undo.size > 20) undo.removeAt(0)
        redo.clear()
        selection = ""
    }

    fun travel(back: Boolean, value: JsonObject): JsonObject {
        val from = if (back) undo else redo
        if (from.isEmpty()) return value
        (if (back) redo else undo).add(value)
        selection = ""
        return from.removeAt(from.lastIndex)
    }
}

@Composable
internal fun ReplyWorkspace(wide: Boolean, close: () -> Unit, content: @Composable () -> Unit) {
    // Dialog windows use a distinct composition. Long-lived interaction
    // state is owned by the block, outside the two presentation branches.
    val scroll = rememberScrollState()
    if (wide) {
        Dialog(
            onDismissRequest = close,
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            Surface(Modifier.fillMaxSize()) {
                Column(Modifier.safeDrawingPadding().imePadding()) {
                    ReplyButton(
                        "Retour à la conversation",
                        close,
                        Modifier.padding(horizontal = 8.dp),
                        style = ReplyButtonStyle.Quiet,
                        icon = "←",
                    )
                    Column(Modifier.weight(1f).verticalScroll(scroll).padding(8.dp)) {
                        content()
                    }
                }
            }
        }
    } else content()
}

@Composable
internal fun ReplyWorkbench(
    result: JsonObject,
    valid: Boolean,
    source: String,
    values: JsonObject,
    history: ReplyHistory,
    restore: (JsonObject) -> Unit,
    append: ((String) -> Unit)?,
) {
    var inspect by remember { mutableStateOf(false) }
    var explain by remember { mutableStateOf(false) }
    val palette = replyPalette()
    FlowRow {
        ReplyButton(
            "Annuler",
            { restore(history.travel(true, values)) },
            style = ReplyButtonStyle.Quiet,
            icon = "↶",
            enabled = history.canUndo,
        )
        ReplyButton(
            "Rétablir",
            { restore(history.travel(false, values)) },
            style = ReplyButtonStyle.Quiet,
            icon = "↷",
            enabled = history.canRedo,
        )
        ReplyButton(
            "Garder un scénario",
            { history.copies.add(result.string("draft") to values) },
            style = ReplyButtonStyle.Quiet,
            icon = "💾",
            enabled = valid && history.copies.size < 3,
        )
    }
    if (history.copies.isNotEmpty()) {
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            history.copies.toList().forEachIndexed { i, scenario ->
                ReplyCard(Modifier.widthIn(max = 300.dp), spacing = 4.dp) {
                    Text("Scénario ${i+1}", style = replyHeading(14), color = palette.ink)
                    Text(
                        scenario.first,
                        Modifier.heightIn(max = 180.dp).verticalScroll(rememberScrollState()),
                        style = MaterialTheme.typography.bodySmall,
                    )
                    FlowRow {
                        ReplyButton(
                            "Dupliquer",
                            {
                                history.push(values)
                                restore(scenario.second)
                            },
                            style = ReplyButtonStyle.Quiet,
                            icon = "⧉",
                        )
                        ReplyButton(
                            "Supprimer",
                            { history.copies.removeAt(i) },
                            style = ReplyButtonStyle.Danger,
                            icon = "🗑",
                        )
                    }
                }
            }
            ReplyCard(
                Modifier.widthIn(max = 300.dp),
                background = palette.sky.background,
                border = palette.sky.ink.copy(alpha = 0.3f),
                spacing = 4.dp,
            ) {
                Text("Actuel", style = replyHeading(14), color = palette.sky.ink)
                Text(
                    result.string("draft"),
                    Modifier.heightIn(max = 180.dp).verticalScroll(rememberScrollState()),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.ink,
                )
            }
        }
    }
    if (result.string("explanation").isNotEmpty()) {
        ReplyDisclosure("Détail du calcul", explain, { explain = !explain }, icon = "🧮") {
            SelectionContainer {
                Text(result.string("explanation"), style = MaterialTheme.typography.bodySmall)
            }
        }
    }
    if (history.selection.isNotEmpty()) {
        ReplyCard(background = palette.lilac.background, border = palette.lilac.background) {
            Text(history.selection, color = palette.lilac.ink)
            FlowRow {
                if (append != null)
                    ReplyButton(
                        "Préparer une question",
                        {
                            append(history.selection)
                            history.selection = ""
                        },
                        style = ReplyButtonStyle.Primary,
                        icon = "❓",
                    )
                ReplyButton(
                    "Fermer",
                    { history.selection = "" },
                    style = ReplyButtonStyle.Quiet,
                    icon = "✖",
                )
            }
        }
    }
    val review = result.string("review").takeIf { valid }.orEmpty()
    ReplyDisclosure("Vérifier et exporter", inspect, { inspect = !inspect }, icon = "📤") {
        Text(
            "Aperçu local · ${result.string("id")} · ${result.string("revision")}",
            style = MaterialTheme.typography.bodySmall,
            color = palette.muted,
        )
        SelectionContainer {
            Text(
                review.ifBlank { "Corrigez les valeurs ou raccourcissez la réponse." },
                Modifier.heightIn(max = 220.dp)
                    .verticalScroll(rememberScrollState())
                    .background(palette.surface, ReplyFieldShape)
                    .padding(10.dp),
                style = MaterialTheme.typography.bodySmall,
            )
        }
        if (append != null && review.isNotEmpty())
            ReplyButton(
                "Ajouter la réponse structurée au brouillon",
                { append(review) },
                style = ReplyButtonStyle.Primary,
                icon = "✍️",
            )
        ReplyExport(source, values, result.string("id"), valid)
    }
}

internal typealias ExportLauncher = (String, ReplyDrafts.Export) -> Boolean

internal val LocalReplyExport = compositionLocalOf<ExportLauncher?> { null }

// Register at the activity root. Recreating the timeline while the system picker is
// open must not drop its result or persist the viewer's text in an Android Bundle.
@Composable
internal fun rememberReplyExport(vm: CairnViewModel): ExportLauncher {
    val context = LocalContext.current.applicationContext
    val drafts = vm.replyDrafts
    val launcher =
        rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri ->
            val export = drafts.takeExport()
            if (uri != null) {
                vm.viewModelScope.launch {
                    val notice =
                        try {
                            requireNotNull(export)
                            withContext(Dispatchers.IO) {
                                requireNotNull(context.contentResolver.openOutputStream(uri, "wt"))
                                    .use { out ->
                                        if (export.format == "pdf") writeReplyPdf(export.text, out)
                                        else out.write(export.text.toByteArray())
                                    }
                            }
                            "Fichier enregistré"
                        } catch (cancel: CancellationException) {
                            throw cancel
                        } catch (_: Exception) {
                            "Impossible d’enregistrer le fichier"
                        }
                    Toast.makeText(context, notice, Toast.LENGTH_SHORT).show()
                }
            }
        }
    return remember(launcher, drafts) {
        { id, export ->
            if (!drafts.beginExport(export)) false
            else
                try {
                    launcher.launch("$id.${export.format}")
                    true
                } catch (_: Exception) {
                    drafts.takeExport()
                    false
                }
        }
    }
}

@Composable
private fun ReplyExport(source: String, values: JsonObject, id: String, enabled: Boolean) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var notice by remember { mutableStateOf("") }
    val launch = LocalReplyExport.current
    val chat = LocalDecisionChat.current?.chat?.id
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        listOf("markdown", "csv", "json", "pdf").forEach { format ->
            ReplyButton(
                if (format == "markdown") "Copier Markdown" else format.uppercase(),
                {
                    scope.launch {
                        val text =
                            ReplyRuntime.evaluate(
                                    context.assets,
                                    buildJsonObject {
                                        put("source", source)
                                        put("values", values)
                                        put("export", if (format == "pdf") "markdown" else format)
                                    },
                                )
                                ?.string("text")
                        when {
                            text.isNullOrEmpty() -> notice = "Export indisponible"
                            format == "markdown" -> {
                                context.copyReply(text)
                                notice = "Markdown copié"
                            }
                            else -> {
                                notice =
                                    if (
                                        chat != null &&
                                            launch?.invoke(
                                                id,
                                                ReplyDrafts.Export(chat, format, text),
                                            ) == true
                                    )
                                        ""
                                    else "Export indisponible"
                            }
                        }
                    }
                },
                style = ReplyButtonStyle.Chip,
                icon = if (format == "markdown") "📋" else "⬇",
                enabled = enabled && (format == "markdown" || (launch != null && chat != null)),
            )
        }
    }
    if (notice.isNotEmpty()) {
        val copied = notice == "Markdown copié"
        ReplyPill(
            notice,
            if (copied) replyPalette().mint else replyPalette().sun,
            icon = if (copied) "✓" else "⚠️",
        )
    }
}

private fun writeReplyPdf(text: String, stream: java.io.OutputStream) {
    val document = PdfDocument()
    try {
        val paint = TextPaint().apply { textSize = 11f }
        val layout =
            StaticLayout.Builder.obtain(text, 0, text.length, paint, 530)
                .setAlignment(Layout.Alignment.ALIGN_NORMAL)
                .build()
        var line = 0
        var pageIndex = 0
        while (line < layout.lineCount) {
            val top = layout.getLineTop(line)
            var end = line + 1
            while (end < layout.lineCount && layout.getLineBottom(end) - top <= 775) end++
            val page =
                document.startPage(PdfDocument.PageInfo.Builder(595, 842, ++pageIndex).create())
            page.canvas.translate(32f, 32f - top)
            page.canvas.clipRect(0, top, 530, layout.getLineTop(end))
            layout.draw(page.canvas)
            document.finishPage(page)
            line = end
        }
        document.writeTo(stream)
    } finally {
        document.close()
    }
}
