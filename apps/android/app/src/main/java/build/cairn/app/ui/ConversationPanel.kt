package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.contracts.TimelineContent
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.flow.first

private val githubOrigin =
    Regex("""(?:(?:https?|ssh|git)://github\.com/|github\.com:)([\w-]+)/([\w.-]+?)(?:\.git)?/?""")

internal fun githubRepositoryUrl(origin: String): String? {
    val (owner, repository) = githubOrigin.matchEntire(origin)?.destructured ?: return null
    if (repository == "." || repository == "..") return null
    return "https://github.com/$owner/$repository"
}

private data class Prompt(val key: String, val label: String, val time: Long)

internal enum class PanelTab {
    SUMMARY,
    FILES,
    MESSAGES,
}

/** Everything about the open conversation: its state and actions, its files, and its messages. */
@Composable
internal fun ConversationPanel(
    title: String,
    /** What is happening, then who works on it and where. */
    status: String,
    agent: String,
    agentKey: String,
    working: Boolean,
    failed: Boolean,
    timeline: List<TimelineEntry>,
    more: Boolean,
    loading: Boolean,
    loadFailed: Boolean,
    /** The oldest loaded position, which changes with each page even when it holds no message. */
    oldest: Long,
    load: () -> Unit,
    /** False until the reader's place is restored: a page added before would shift it. */
    ready: Boolean = true,
    close: () -> Unit,
    jump: (String) -> Unit,
    rename: (() -> Unit)? = null,
    error: String? = null,
    clearError: () -> Unit = {},
    fileCount: Int = 0,
    files: @Composable () -> Unit = {},
    latest: () -> Unit = {},
    summary: @Composable ColumnScope.() -> Unit = {},
) {
    var tab by rememberSaveable { mutableStateOf(PanelTab.SUMMARY) }
    val prompts = remember(timeline) { panelPrompts(timeline) }
    // The history can grow while the panel slides away: jump within what is loaded by then.
    val currentJump by rememberUpdatedState(jump)
    val currentLatest by rememberUpdatedState(latest)
    val tabs = rememberSaveableStateHolder()
    ChatDrawer(
        left = false,
        title = "Conversation",
        close = close,
        error = error,
        clearError = clearError,
    ) { dismiss ->
        BoxWithConstraints(Modifier.fillMaxSize()) {
            // Above a landscape keyboard, what is typed and found comes before who it is about.
            val cramped = maxHeight < 240.dp
            // The header does not scroll: the full title stays in the conversation's details.
            val short = maxHeight < 280.dp * LocalDensity.current.fontScale
            Column {
                if (!cramped)
                    Row(
                        Modifier.fillMaxWidth()
                            .padding(start = 14.dp, end = 6.dp, top = 10.dp, bottom = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        if (working) WorkingAvatar(agent, agentKey, 48.dp)
                        else AgentAvatar(agent, agentKey, 48.dp)
                        Column(Modifier.weight(1f)) {
                            Row(
                                Modifier.clip(RoundedCornerShape(10.dp))
                                    .then(
                                        if (rename != null)
                                            Modifier.clickable(role = Role.Button, onClick = rename)
                                        else Modifier
                                    )
                                    .heightIn(min = if (rename != null) 32.dp else 0.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    title,
                                    Modifier.weight(1f, fill = false).semantics { heading() },
                                    style = MaterialTheme.typography.titleMedium,
                                    maxLines = if (short) 1 else 3,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (rename != null)
                                    Icon(
                                        CairnIcons.Pencil,
                                        "Renommer",
                                        Modifier.size(14.dp),
                                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                            }
                            Text(
                                status,
                                style = MaterialTheme.typography.bodySmall,
                                color =
                                    if (failed) MaterialTheme.colorScheme.error
                                    else MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = if (short) 1 else 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        RoundAction("Fermer le panneau", CairnIcons.Close, outlined = true) {
                            dismiss {}
                        }
                    }
                SignalTabs(
                    listOf(
                        SignalTab(PanelTab.SUMMARY, "Résumé"),
                        SignalTab(
                            PanelTab.FILES,
                            "Fichiers",
                            fileCount.takeIf { it > 0 }?.toString(),
                        ),
                        SignalTab(
                            PanelTab.MESSAGES,
                            "Messages",
                            if (prompts.isEmpty()) null
                            else "${prompts.size}${if (more) "+" else ""}",
                        ),
                    ),
                    tab,
                    Modifier.padding(horizontal = 14.dp),
                ) {
                    tab = it
                }
                tabs.SaveableStateProvider(tab.name) {
                    when (tab) {
                        PanelTab.SUMMARY ->
                            Column(
                                Modifier.fillMaxSize()
                                    .testTag("conversation-panel")
                                    .verticalScroll(rememberScrollState())
                                    .padding(
                                        start = 18.dp,
                                        end = 18.dp,
                                        top = 12.dp,
                                        bottom = 20.dp,
                                    ),
                                content = summary,
                            )
                        PanelTab.FILES ->
                            Box(Modifier.fillMaxSize().padding(top = 12.dp)) { files() }
                        PanelTab.MESSAGES ->
                            PanelMessages(
                                prompts,
                                more,
                                loading,
                                loadFailed,
                                oldest,
                                ready,
                                load,
                                jump = { key -> dismiss { currentJump(key) } },
                                latest = { dismiss { currentLatest() } },
                            )
                    }
                }
            }
        }
    }
}

private fun panelPrompts(timeline: List<TimelineEntry>): List<Prompt> =
    timeline.asReversed().mapNotNull { item ->
        val card = item.card ?: return@mapNotNull null
        val message = card.content as? TimelineContent.A ?: return@mapNotNull null
        Prompt(
            item.key,
            card.messageText().trim().ifEmpty { "Pièce jointe" },
            message.sentAt,
        )
    }

/**
 * The reader's own messages, newest first. Older ones load as the end of the list comes near; a
 * search looks further back only when asked, since that downloads the replies between them too.
 */
@Composable
private fun PanelMessages(
    prompts: List<Prompt>,
    more: Boolean,
    loading: Boolean,
    failed: Boolean,
    oldest: Long,
    ready: Boolean,
    load: () -> Unit,
    jump: (String) -> Unit,
    latest: () -> Unit,
) {
    var query by rememberSaveable { mutableStateOf("") }
    val zone = ZoneId.systemDefault()
    val clock = remember(zone) { DateTimeFormatter.ofPattern("HH:mm").withZone(zone) }
    val term = query.trim()
    val today = LocalDate.now(zone)
    val groups =
        remember(prompts, term, today, zone) {
            prompts
                .filter {
                    it.label.contains(term, ignoreCase = true) ||
                        reviewPreview(it.label).contains(term, ignoreCase = true) ||
                        clock.format(Instant.ofEpochMilli(it.time)).contains(term)
                }
                .groupBy { messageDay(it.time, today, zone) }
        }
    val list = rememberLazyListState()
    val currentLoad by rememberUpdatedState(load)
    val searching = term.isNotEmpty()
    // Several pages can hold a single message: keep asking until the list extends past its window.
    // A fast page can arrive before its loading state shows, so the boundary restarts this too.
    // Each page also downloads the replies: after a few without any message, wait to be asked.
    var barren by remember(prompts.size) { mutableIntStateOf(0) }
    val automatic = ready && !failed && !searching && barren < BARREN_PAGES
    LaunchedEffect(list, more, loading, automatic, oldest) {
        if (!more || loading || !automatic) return@LaunchedEffect
        snapshotFlow {
            val info = list.layoutInfo
            val last = info.visibleItemsInfo.lastOrNull()?.index ?: return@snapshotFlow false
            last >= info.totalItemsCount - MESSAGES_AHEAD
        }
            .first { it }
        barren++
        currentLoad()
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        // With a landscape keyboard, the button scrolls with the messages instead of hiding them.
        val compact = maxHeight < 320.dp
        val toLatest: @Composable () -> Unit = {
            SignalButton(
                "Aller au dernier message",
                Modifier.fillMaxWidth().padding(vertical = 10.dp),
                icon = CairnIcons.Bottom,
                container = MaterialTheme.colorScheme.primary,
                content = MaterialTheme.colorScheme.onPrimary,
                expand = true,
                onClick = latest,
            )
        }
        Column(Modifier.padding(horizontal = 18.dp)) {
            LazyColumn(
                Modifier.weight(1f).fillMaxWidth().testTag("conversation-messages"),
                state = list,
                contentPadding = PaddingValues(vertical = 12.dp),
            ) {
                item(key = "search") {
                    SearchField("Chercher un message ou une heure", query) { query = it }
                }
                groups.forEach { (day, messages) ->
                    item(key = "day:$day") { SignalSection(day) }
                    itemsIndexed(messages, key = { _, it -> it.key }) { index, prompt ->
                        MessageRow(prompt, clock) { jump(prompt.key) }
                        if (index < messages.lastIndex) RowDivider(0.dp)
                    }
                }
                if (groups.isEmpty() && !(more && !searching))
                    item(key = "empty") {
                        Text(
                            if (!searching) "Aucun message."
                            else if (more) "Aucun résultat dans les messages chargés."
                            else "Aucun résultat.",
                            Modifier.padding(vertical = 12.dp),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                if (more)
                    item(key = "more") {
                        when {
                            loading || automatic || !ready ->
                                Box(
                                    Modifier.fillMaxWidth().padding(16.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    CircularProgressIndicator(
                                        Modifier.size(20.dp).semantics {
                                            contentDescription = "Chargement des messages"
                                        },
                                        strokeWidth = 2.dp,
                                    )
                                }
                            else ->
                                TextButton(
                                    {
                                        barren = 0
                                        load()
                                    },
                                    Modifier.fillMaxWidth(),
                                ) {
                                    Text(
                                        if (failed) "Réessayer le chargement"
                                        else "Chercher plus loin"
                                    )
                                }
                        }
                    }
                if (compact) item(key = "latest") { toLatest() }
            }
            if (!compact) toLatest()
        }
    }
}

private const val MESSAGES_AHEAD = 4
private const val BARREN_PAGES = 5

internal fun messageDay(time: Long, today: LocalDate, zone: ZoneId): String {
    val day = Instant.ofEpochMilli(time).atZone(zone).toLocalDate()
    return when (day) {
        today -> "Aujourd’hui"
        today.minusDays(1) -> "Hier"
        else ->
            DateTimeFormatter.ofPattern(
                    if (day.year == today.year) "EEEE d MMMM" else "d MMMM yyyy",
                    Locale.FRENCH,
                )
                .format(day)
                .replaceFirstChar { it.titlecase(Locale.FRENCH) }
    }
}

@Composable
private fun MessageRow(prompt: Prompt, clock: DateTimeFormatter, open: () -> Unit) {
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .clickable(role = Role.Button, onClick = open)
            .heightIn(min = 52.dp)
            .padding(vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(
            remember(prompt.label) { reviewPreview(prompt.label) },
            Modifier.weight(1f),
            style = MaterialTheme.typography.bodyMedium,
            maxLines = 3,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            clock.format(Instant.ofEpochMilli(prompt.time)),
            Modifier.padding(top = 2.dp),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** The project the conversation works in, with its repository when GitHub hosts it. */
@Composable
internal fun PanelProject(name: String, repository: String?) {
    val handler = LocalUriHandler.current
    var failed by remember(repository) { mutableStateOf(false) }
    SignalRow(
        name,
        "Projet",
        leading = { RowMark(CairnIcons.Folder) },
        trailing = {
            if (repository != null)
                TextButton(
                    onClick = {
                        failed = runCatching { handler.openUri(repository) }.isFailure
                        if (!failed) Analytics.track("project_repository_opened")
                    }
                ) {
                    Text("GitHub ↗")
                }
        },
    )
    if (failed) Text("Impossible d’ouvrir GitHub.", color = MaterialTheme.colorScheme.error)
}

/** How full the agent's context is; a press opens the measurements behind it. */
@Composable
internal fun PanelContext(
    context: ContextSummary,
    /** Null when this agent cannot compact its context. */
    compact: PanelCompaction? = null,
) {
    var details by rememberSaveable { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    Surface(
        onClick = { details = true },
        modifier = Modifier.fillMaxWidth().testTag("menu-context"),
        shape = RoundedCornerShape(20.dp),
        color = colors.surface,
        border = BorderStroke(1.dp, colors.outlineVariant),
    ) {
        Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 12.dp)) {
            // At large font sizes a token count can fill a whole line on its own.
            FlowRow(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    buildAnnotatedString {
                        withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) {
                            append("Contexte")
                        }
                        withStyle(SpanStyle(color = colors.onSurfaceVariant)) {
                            append(" · ${context.short}")
                        }
                    },
                    Modifier.padding(vertical = 10.dp),
                    style = MaterialTheme.typography.bodyMedium,
                )
                if (compact != null)
                    TextButton(compact.start, enabled = compact.enabled) {
                        Text(if (compact.running) "Compaction…" else "Compacter")
                    }
            }
            context.percent?.let { percent ->
                LinearProgressIndicator(
                    progress = { percent / 100f },
                    modifier = Modifier.fillMaxWidth().padding(end = 8.dp, top = 2.dp),
                    trackColor = colors.surfaceContainerHigh,
                    gapSize = 0.dp,
                    drawStopIndicator = {},
                )
            }
            // Why it waits, as web shows under the item.
            compact?.reason?.let {
                Text(
                    it,
                    Modifier.padding(top = 8.dp, end = 8.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant,
                )
            }
        }
    }
    if (details)
        DetailSheet("Contexte", { details = false }) {
            Text(context.label)
            context.details.forEach { Text(it, style = MaterialTheme.typography.bodySmall) }
        }
}

internal class PanelCompaction(
    val enabled: Boolean,
    val running: Boolean,
    val reason: String?,
    val start: () -> Unit,
)

@Composable
internal fun DrawerMark(icon: ImageVector, color: Color) {
    RowMark(icon, color, color.copy(alpha = .13f))
}
