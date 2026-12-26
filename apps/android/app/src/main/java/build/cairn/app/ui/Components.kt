@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import android.content.Context
import android.content.Intent
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.res.ResourcesCompat
import androidx.core.net.toUri
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import build.cairn.app.R
import build.cairn.app.data.*
import io.noties.markwon.Markwon
import io.noties.markwon.ext.strikethrough.StrikethroughPlugin
import io.noties.markwon.ext.tables.TablePlugin
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.withContext

fun date(value: Long?): String =
    value
        ?.takeIf { it > 0 }
        ?.let {
            DateTimeFormatter.ofPattern("dd MMM yyyy · HH:mm")
                .withZone(ZoneId.systemDefault())
                .format(Instant.ofEpochMilli(it))
        } ?: "—"

fun duration(execution: ConversationExecution): String =
    execution.startedAt?.let {
        val totalSeconds =
            ((execution.finishedAt ?: System.currentTimeMillis()) - it).coerceAtLeast(0) / 1000
        val hours = totalSeconds / 3600
        val minutes = (totalSeconds % 3600) / 60
        val seconds = totalSeconds % 60
        when {
            hours > 0 -> "${hours}h ${minutes}m ${seconds}s"
            minutes > 0 -> "${minutes}m ${seconds}s"
            else -> "${seconds}s"
        }
    } ?: "—"

@Composable
inline fun <reified T : Any> rememberForm(initial: T): MutableState<T> =
    rememberSaveable(
        stateSaver =
            Saver(
                save = { wireJson.encodeToString(it) },
                restore = { wireJson.decodeFromString<T>(it) },
            )
    ) {
        mutableStateOf(initial)
    }

@Composable
fun Poll(key: Any?, interval: Long = 3000, action: suspend () -> Unit) {
    val owner = LocalLifecycleOwner.current
    val latest by rememberUpdatedState(action)
    LaunchedEffect(owner, key) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                latest()
                delay(interval)
            }
        }
    }
}

@Composable
fun Page(content: @Composable ColumnScope.() -> Unit) {
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        content = content,
    )
}

@Composable
fun Heading(title: String, subtitle: String = "") {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(title, style = MaterialTheme.typography.headlineSmall)
        if (subtitle.isNotBlank())
            Text(
                subtitle,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodyMedium,
            )
    }
}

@Composable
fun Panel(content: @Composable ColumnScope.() -> Unit) {
    SignalCard(Modifier.fillMaxWidth(), padding = PaddingValues(18.dp)) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp), content = content)
    }
}

@Composable
fun Empty(
    title: String = "Rien pour le moment",
    text: String = "Les éléments de votre espace apparaîtront ici.",
) {
    Panel {
        Text(title, style = MaterialTheme.typography.titleMedium)
        Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
fun ErrorNotice(message: String, dismiss: () -> Unit) {
    Notice(message, tone = NoticeTone.ERROR, maxLines = 4) {
        IconButton(onClick = dismiss) {
            Icon(
                CairnIcons.Close,
                "Masquer l’erreur",
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/**
 * A quiet line while the workspace cannot be reached. It is not an error to dismiss: it leaves on
 * its own once the connection returns.
 */
@Composable
fun ConnectionLostNotice(visible: Boolean) {
    androidx.compose.animation.AnimatedVisibility(
        visible,
        enter = androidx.compose.animation.expandVertically() + androidx.compose.animation.fadeIn(),
        exit = androidx.compose.animation.shrinkVertically() + androidx.compose.animation.fadeOut(),
    ) {
        Row(
            Modifier.fillMaxWidth().padding(vertical = 4.dp).semantics {
                liveRegion = LiveRegionMode.Polite
            },
            horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CircularProgressIndicator(
                Modifier.size(10.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                strokeWidth = 1.5.dp,
            )
            Text(
                "Connexion perdue · reconnexion…",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** Inline feedback for windows and pages that cannot show the workspace snackbar. */
internal data class ConnectionFeedback(val lost: Boolean = false, val notice: String? = null)

internal val LocalConnectionFeedback = compositionLocalOf { ConnectionFeedback() }

@Composable
internal fun ConnectionFeedbackNotice() {
    val feedback = LocalConnectionFeedback.current
    ConnectionLostNotice(feedback.lost)
    feedback.notice?.let {
        Text(
            it,
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

internal fun statusLabel(value: String): String =
    when (value) {
        "idle" -> "Pas encore démarrée"
        "running" -> "En cours"
        "queued" -> "En attente"
        "waiting" -> "Attente programmée"
        "succeeded" -> "Terminée"
        "failed" -> "Échec"
        "cancelled" -> "Annulée"
        "interrupted" -> "Interrompue"
        else -> value
    }

@Composable
fun Status(value: String) {
    val label = statusLabel(value)
    val (container, content) =
        when (value) {
            "failed",
            "interrupted" -> signal.attentionSoft to signal.attention
            "running",
            "waiting",
            "queued" ->
                MaterialTheme.colorScheme.primaryContainer to
                    MaterialTheme.colorScheme.onPrimaryContainer
            "succeeded" -> signal.success.copy(alpha = 0.14f) to signal.success
            else ->
                MaterialTheme.colorScheme.surfaceVariant to
                    MaterialTheme.colorScheme.onSurfaceVariant
        }
    Surface(color = container, shape = androidx.compose.foundation.shape.CircleShape) {
        Text(
            label,
            Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
            style = MaterialTheme.typography.labelMedium,
            fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
            color = content,
        )
    }
}

@Composable
fun Field(
    label: String,
    value: String,
    onChange: (String) -> Unit,
    lines: Int = 1,
    enabled: Boolean = true,
    keyboardOptions: KeyboardOptions = InputKeyboards.Sentences,
    help: String? = null,
) {
    OutlinedTextField(
        value,
        onChange,
        Modifier.fillMaxWidth(),
        label = { Text(label) },
        trailingIcon = help?.let { { HelpTip(label, it) } },
        keyboardOptions = keyboardOptions,
        minLines = lines,
        maxLines = if (lines == 1) 1 else 20,
        singleLine = lines == 1,
        enabled = enabled,
    )
}

@Composable
fun Choice(
    label: String,
    selected: String,
    choices: List<Pair<String, String>>,
    help: String? = null,
    onChange: (String) -> Unit,
) = Choice(label, selected, choices, enabled = true, help = help, onChange = onChange)

@Composable
fun Choice(
    label: String,
    selected: String,
    choices: List<Pair<String, String>>,
    enabled: Boolean,
    help: String? = null,
    onChange: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Column {
        Explained(label, help) {
            Text(
                label,
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.labelLarge,
            )
        }
        OutlinedButton(
            onClick = { expanded = true },
            enabled = enabled,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(choices.find { it.first == selected }?.second ?: "Choisir…")
        }
        DropdownMenu(expanded, { expanded = false }) {
            choices.forEach { (key, name) ->
                DropdownMenuItem(
                    text = { Text(name) },
                    enabled = enabled,
                    onClick = {
                        expanded = false
                        onChange(key)
                    },
                )
            }
        }
    }
}

@Composable
fun Toggle(
    label: String,
    checked: Boolean,
    help: String? = null,
    onChange: (Boolean) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 48.dp)
            .toggleable(value = checked, role = Role.Switch, onValueChange = onChange),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
    ) {
        Text(label, Modifier.weight(1f))
        if (help != null) HelpTip(label, help)
        Switch(checked, null)
    }
}

@Composable
fun Editor(
    title: String,
    busy: Boolean,
    error: String?,
    close: () -> Unit,
    save: () -> Unit,
    valid: Boolean = true,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scroll = rememberScrollState()
    var saveAttempt by remember { mutableIntStateOf(0) }
    var handledSaveAttempt by remember { mutableIntStateOf(0) }

    // A retry can finish with the same error before a busy frame is drawn.
    LaunchedEffect(saveAttempt, busy, error) {
        if (saveAttempt == handledSaveAttempt || busy) return@LaunchedEffect
        if (error != null) scroll.scrollTo(0)
        handledSaveAttempt = saveAttempt
    }
    Dialog(
        onDismissRequest = { if (!busy) close() },
        properties =
            DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        val focusManager = LocalFocusManager.current
        Scaffold(
            modifier = Modifier.fillMaxSize().imePadding(),
            topBar = {
                Column(Modifier.windowInsetsPadding(TopAppBarDefaults.windowInsets)) {
                    SignalPageHeader(title, back = { if (!busy) close() })
                    Column(Modifier.padding(horizontal = 20.dp)) { ConnectionFeedbackNotice() }
                }
            },
            bottomBar = {
                DockSurface(Modifier.navigationBarsPadding(), tag = "editor-save-bar") {
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        TextButton(onClick = close, enabled = !busy) { Text("Annuler") }
                        Button(
                            onClick = {
                                // A focused field can scroll itself back into view as the IME
                                // resizes.
                                focusManager.clearFocus()
                                saveAttempt++
                                save()
                            },
                            enabled = valid && !busy,
                        ) {
                            Text("Enregistrer")
                        }
                    }
                }
            },
            containerColor = MaterialTheme.colorScheme.background,
        ) { padding ->
            Column(
                Modifier.padding(padding).fillMaxSize().verticalScroll(scroll).padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (error != null) Text(error, color = MaterialTheme.colorScheme.error)
                content()
            }
        }
    }
}

@Composable
fun Confirm(
    title: String,
    description: String,
    busy: Boolean,
    error: String?,
    dismiss: () -> Unit,
    details: (@Composable () -> Unit)? = null,
    action: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = { if (!busy) dismiss() },
        title = { Text(title) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                Text(description)
                details?.invoke()
                ConnectionFeedbackNotice()
                if (error != null) Text(error, color = MaterialTheme.colorScheme.error)
            }
        },
        confirmButton = { TextButton(onClick = action, enabled = !busy) { Text("Confirmer") } },
        dismissButton = { TextButton(onClick = dismiss, enabled = !busy) { Text("Annuler") } },
    )
}

/** Larger messages render off the main thread first, behind a reserved placeholder. */
private const val MARKDOWN_SYNC_RENDER = 8 * 1024

/** Cairn file links open in the app; other http(s) links open in Custom Tabs. */
private fun openMarkdownLink(context: Context, link: String, openArtifact: (String) -> Boolean) {
    if (openArtifact(link)) return
    val uri = link.toUri()
    if (uri.scheme in setOf("https", "http") && uri.host != null) {
        runCatching { CustomTabsIntent.Builder().build().launchUrl(context, uri) }
            .onFailure {
                android.widget.Toast.makeText(
                        context,
                        "Aucune application disponible pour ouvrir ce lien.",
                        android.widget.Toast.LENGTH_LONG,
                    )
                    .show()
            }
    }
}

/**
 * Conflation can skip a restored version. Keep its revision on subsequent inputs until a render
 * containing that history is actually displayed.
 */
internal data class MarkdownVersion(
    val text: String,
    val streaming: Boolean,
    val history: Long = 0,
) {
    fun next(value: String, writing: Boolean, live: Boolean): MarkdownVersion {
        if (value == text && writing == streaming) return this
        return MarkdownVersion(value, writing, if (live) history else history + 1)
    }

    fun animatesFrom(previous: MarkdownVersion?) = previous != null && previous.history == history
}

@Composable
fun Markdown(content: String, streaming: Boolean = false, reply: Boolean = false) {
    val openArtifact by rememberUpdatedState(LocalArtifactLinks.current)
    val context = LocalContext.current
    val color = MaterialTheme.colorScheme.onSurface.toArgb()
    val linkColor = MaterialTheme.colorScheme.primary.toArgb()
    val api = LocalMessageFiles.current?.vm?.api
    val markwon =
        remember(context, api) {
            Markwon.builder(context)
                .usePlugin(TablePlugin.create(markdownTableTheme(context)))
                .usePlugin(StrikethroughPlugin.create())
                .usePlugin(MarkdownImages(api?.origin, api?.installationId))
                .usePlugin(
                    object : io.noties.markwon.AbstractMarkwonPlugin() {
                        override fun configureTheme(
                            builder: io.noties.markwon.core.MarkwonTheme.Builder
                        ) {
                            builder
                                .bulletWidth((4 * context.resources.displayMetrics.density).toInt())
                                .headingBreakHeight(0)
                                .headingTextSizeMultipliers(
                                    floatArrayOf(1.4f, 1.2f, 1.075f, 1f, 1f, 1f)
                                )
                        }

                        override fun configureConfiguration(
                            builder: io.noties.markwon.MarkwonConfiguration.Builder
                        ) {
                            builder.linkResolver { view, link ->
                                openMarkdownLink(view.context, link, openArtifact)
                            }
                        }
                    }
                )
                .build()
        }
    val rendering = LocalMarkdownRendering.current
    val initial = remember(markwon, rendering) { MarkdownRenderPass(rendering) }
    DisposableEffect(markwon, rendering) {
        initial.begin()
        onDispose { initial.finish() }
    }
    val currentContent by rememberUpdatedState(content)
    val visible =
        remember(content, streaming) { if (streaming) streamingText(content) else content }
    val liveMoments = LocalLiveMoments.current
    val syntax = rememberRuleSyntax()
    val renderer =
        remember(markwon, reply) { MarkdownBlocks(markwon, DiagramFonts.get(context), reply) }
    // Diagrams showing their code; re-renders while streaming keep the reader's choice.
    val sourceViews = remember { mutableStateMapOf<String, Boolean>() }
    // A row scrolled into view must be measured at its real height at once: an estimated
    // placeholder resizes after rendering and moves the text the reader is looking at.
    var input by remember(renderer) { mutableStateOf(MarkdownVersion(visible, streaming)) }
    SideEffect { input = input.next(visible, streaming, liveMoments()) }
    var rendered by
        remember(renderer) {
            mutableStateOf(input.takeIf { it.text.length <= MARKDOWN_SYNC_RENDER })
        }
    var animate by remember(renderer) { mutableStateOf(liveMoments()) }
    var blocks by
        remember(renderer) {
            mutableStateOf(rendered?.let { renderer.render(it.text, it.streaming) }.orEmpty())
        }
    LaunchedEffect(renderer, rendering) {
        // Keep displaying the last complete render while working. Conflation applies
        // to whole texts, after the stream accumulator has accepted every delta.
        snapshotFlow { input }
            .conflate()
            .collect { version ->
                if (version != rendered) {
                    val next =
                        withContext(Dispatchers.Default) {
                            renderer.render(version.text, version.streaming)
                        }
                    animate = version.animatesFrom(rendered)
                    blocks = next
                    rendered = version
                }
                withFrameNanos {}
                withFrameNanos {}
                initial.finish()
                rendering?.changed()
                delay(80)
            }
    }
    val copyText = remember { { currentContent } }
    val growth =
        if (streaming && reply && animate)
            Modifier.animateContentSize(androidx.compose.animation.core.tween(150))
        else Modifier
    Column(
        Modifier.fillMaxWidth().then(growth),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        if (blocks.isEmpty() && content.isNotBlank()) {
            // A zero-height lazy row can be skipped and disposed before its async
            // renderer finishes, making older messages impossible to scroll into.
            // Reserve bounded space until the first real measurement is available.
            val sample = content.take(2048)
            val lines = (sample.length / 48 + sample.count { it == '\n' } + 1).coerceIn(2, 32)
            val lineHeight =
                with(androidx.compose.ui.platform.LocalDensity.current) { 24.sp.toDp() }
            Spacer(Modifier.fillMaxWidth().height(lineHeight * lines))
        }
        blocks.forEachIndexed { index, block ->
            key(index) {
                val diagram = block.diagram
                if (block.artifact != null) {
                    InlineArtifact(block.artifact, block.text.toString(), allowHtml = reply)
                } else if (diagram != null) {
                    DiagramFigure(
                        diagram,
                        showSource = sourceViews[diagram.source] == true,
                        onShowSource = { sourceViews[diagram.source] = it },
                        openLink = { openMarkdownLink(context, it, openArtifact) },
                    )
                } else if (block.sourceLink != null) {
                    Surface(
                        onClick = { openMarkdownLink(context, block.sourceLink, openArtifact) },
                        shape = MaterialTheme.shapes.extraLarge,
                        color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        contentColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    ) {
                        Row(
                            Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Icon(CairnIcons.External, null, Modifier.size(14.dp))
                            MarkdownBlockView(
                                markwon,
                                block,
                                color,
                                MaterialTheme.colorScheme.onSurfaceVariant.toArgb(),
                                copyText,
                                Modifier.weight(1f, fill = false),
                            )
                        }
                    }
                } else if (block.codeLanguage != null) {
                    Surface(
                        shape = MaterialTheme.shapes.large,
                        color = MaterialTheme.colorScheme.surfaceContainer,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column {
                            Row(
                                Modifier.fillMaxWidth().padding(start = 16.dp, end = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    block.codeLanguage,
                                    Modifier.weight(1f),
                                    style = MaterialTheme.typography.labelMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                )
                                CopyButton("Copier", block.text.toString())
                            }
                            HorizontalDivider(
                                color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f)
                            )
                            MarkdownBlockView(
                                markwon,
                                remember(block, syntax) { highlightSnippet(block, syntax) },
                                color,
                                linkColor,
                                copyText,
                                Modifier.fillMaxWidth().padding(16.dp),
                                streaming && animate,
                            )
                        }
                    }
                } else if (block.grid != null) {
                    ReplyTable(block.grid, streaming && animate) {
                        openMarkdownLink(context, it, openArtifact)
                    }
                } else if (block.tableColumns > 0) {
                    BoxWithConstraints(Modifier.fillMaxWidth()) {
                        val minimum =
                            with(androidx.compose.ui.platform.LocalDensity.current) {
                                (96 * block.tableColumns).sp.toDp()
                            }
                        val width = maxOf(maxWidth, minimum)
                        Box(
                            Modifier.fillMaxWidth()
                                .horizontalScroll(rememberScrollState())
                                .testTag("markdown-table")
                        ) {
                            MarkdownBlockView(
                                markwon,
                                block,
                                color,
                                linkColor,
                                copyText,
                                Modifier.width(width),
                                tableWidth =
                                    with(androidx.compose.ui.platform.LocalDensity.current) {
                                        width.roundToPx()
                                    },
                            )
                        }
                    }
                } else {
                    MarkdownBlockView(
                        markwon,
                        block,
                        color,
                        linkColor,
                        copyText,
                        streaming = streaming,
                        animate = animate && liveMoments(),
                        caret =
                            reply && streaming && index == blocks.lastIndex && block.endsInProse(),
                    )
                }
            }
        }
    }
}

@Composable
private fun MarkdownBlockView(
    markwon: Markwon,
    block: MarkdownBlock,
    color: Int,
    linkColor: Int,
    copyText: () -> String,
    modifier: Modifier = Modifier.fillMaxWidth(),
    streaming: Boolean = false,
    tableWidth: Int = 0,
    animate: Boolean = true,
    caret: Boolean = false,
) {
    val style =
        when {
            block.sourceLink != null -> MaterialTheme.typography.labelLarge
            block.codeLanguage != null -> MaterialTheme.typography.bodyMedium
            else -> MaterialTheme.typography.bodyLarge
        }
    val textSizePx =
        with(androidx.compose.ui.platform.LocalDensity.current) {
            style.fontSize.toPx()
        }
    val lineHeightPx =
        with(androidx.compose.ui.platform.LocalDensity.current) {
            style.lineHeight.toPx()
        }
    val askAbout = LocalSideQuestionAsk.current
    val live = LocalLiveMoments.current
    AndroidView(
        factory = { context ->
            MarkdownTextView(context, copyText).apply {
                typeface =
                    if (block.codeLanguage != null) android.graphics.Typeface.MONOSPACE
                    else ResourcesCompat.getFont(context, R.font.cairn_body)
            }
        },
        modifier = modifier,
        update = {
            it.askAbout = askAbout
            if (it.textSize != textSizePx)
                it.setTextSize(android.util.TypedValue.COMPLEX_UNIT_PX, textSizePx)
            val metrics = it.paint.fontMetrics
            val extra = (lineHeightPx - (metrics.descent - metrics.ascent)).coerceAtLeast(0f)
            if (it.lineSpacingExtra != extra || it.lineSpacingMultiplier != 1f)
                it.setLineSpacing(extra, 1f)
            it.setTextColor(color)
            it.setLinkTextColor(linkColor)
            it.bind(markwon, block, streaming && animate, tableWidth)
            // The caret follows the last words while the reply is written, and fades once the
            // reply is complete.
            it.showCaret(caret, fade = !streaming && live())
        },
    )
}

@Composable
fun Code(value: String) {
    SelectionContainer {
        Text(value, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
fun ShareButton(text: String) {
    val context = LocalContext.current
    ActionIcon(
        "Partager",
        Icons.Default.Share,
        onClick = {
            context.startActivity(
                Intent.createChooser(
                    Intent(Intent.ACTION_SEND).apply {
                        type = "text/plain"
                        putExtra(Intent.EXTRA_TEXT, text)
                    },
                    "Partager",
                )
            )
        },
    )
}

@Composable
fun ExternalButton(label: String, url: String) {
    val context = LocalContext.current
    val uri = url.toUri()
    if (uri.scheme in setOf("https", "http") && uri.host != null) {
        OutlinedButton(
            onClick = { runCatching { CustomTabsIntent.Builder().build().launchUrl(context, uri) } }
        ) {
            Text(label)
        }
    }
}

@Composable
fun CopyButton(label: String, value: String, sensitive: Boolean = false, html: String? = null) {
    val context = LocalContext.current
    var text by remember(value, label) { mutableStateOf(label) }
    TextButton(
        onClick = {
            text =
                try {
                    val clipboard =
                        context.getSystemService(android.content.ClipboardManager::class.java)
                    val clip =
                        if (html == null) android.content.ClipData.newPlainText(label, value)
                        else android.content.ClipData.newHtmlText(label, value, html)
                    if (sensitive)
                        clip.description.extras =
                            android.os.PersistableBundle().apply {
                                putBoolean("android.content.extra.IS_SENSITIVE", true)
                            }
                    clipboard.setPrimaryClip(clip)
                    "Copié"
                } catch (_: Exception) {
                    "Échec de la copie · Réessayer"
                }
        }
    ) {
        Text(text)
    }
}
