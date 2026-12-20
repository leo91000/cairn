@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import build.cairn.app.data.ApiException
import build.cairn.app.data.ReplyWorkspaceBlock
import build.cairn.app.data.ReplyWorkspaceHost
import build.cairn.app.data.ReplyWorkspaceState
import build.cairn.app.data.segment
import build.cairn.contracts.ReplyWorkspaceInput
import build.cairn.contracts.manageReplyWorkspace
import build.cairn.contracts.readReplyWorkspace
import kotlinx.coroutines.delay
import kotlinx.serialization.json.*

/** The installation calls, link and snapshot partition of one conversation's block workspaces. */
@Composable
internal fun rememberReplyWorkspaceHost(chat: DecisionChat): ReplyWorkspaceHost {
    val context = LocalContext.current.applicationContext
    val vm = chat.vm
    val id = chat.chat.id
    val owner = chat.state.isOwner
    val partition = vm.replyWorkspaceScope()
    return remember(vm, id, owner, partition) {
        ReplyWorkspaceHost(
            chat = id,
            owner = owner,
            // Android words its interface in French.
            fr = true,
            evaluate = { ReplyRuntime.workspace(context.assets, it) },
            call = { manage, args ->
                val input = ReplyWorkspaceInput(args = args, chatId = id)
                val output =
                    try {
                        if (manage) vm.api.manageReplyWorkspace(input)
                        else vm.api.readReplyWorkspace(input)
                    } catch (error: ApiException) {
                        vm.replyWorkspaceRefused(error)
                        throw error
                    }
                output.data
            },
            copyLink = { block ->
                // The web chat opens and highlights the block named by `block`.
                val link = runCatching {
                    webPage(vm.api, "/chats/${segment(id)}") + "?block=${segment(block)}"
                }
                    .getOrNull()
                if (link != null) {
                    context.copyReply(link)
                    Toast.makeText(context, "Lien vers le bloc copié", Toast.LENGTH_SHORT).show()
                }
            },
            cache = partition?.let { vm.replyWorkspaceCache },
            scope = partition,
        )
    }
}

/**
 * Ticks every [delayMillis] while [active] and the screen is resumed. Outputs that keep the delay
 * keep the deadline, so typing or playback never postpones a subscription, as on the web; a new
 * delay, a pause or leaving the composition restarts or stops it, so ticks never stack.
 */
@Composable
internal fun ReplyWorkspaceTicks(delayMillis: Long, active: Boolean, tick: () -> Unit) {
    val stage by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val running = active && delayMillis > 0 && stage.isAtLeast(Lifecycle.State.RESUMED)
    val current by rememberUpdatedState(tick)
    LaunchedEffect(delayMillis, running) {
        // A tick refused while an evaluation runs is tried again on the next interval.
        while (running) {
            delay(delayMillis)
            current()
        }
    }
}

/** Renders the fixed workspace program's view: selectable text, buttons and bounded fields. */
@Composable
internal fun ReplyWorkspacePanel(
    state: ReplyWorkspaceState,
    block: ReplyWorkspaceBlock,
    host: ReplyWorkspaceHost,
    restore: suspend (JsonObject, JsonArray) -> Unit,
) {
    val currentRestore by rememberUpdatedState(restore)
    var visible by remember { mutableStateOf(false) }
    // Opening asks the installation; later edits of the block only render, as on the web.
    var openedBlock by remember(state, host) { mutableStateOf(block) }
    LaunchedEffect(state, host) {
        openedBlock = block
        state.bind(block, host) { values, scenarios -> currentRestore(values, scenarios) }
        state.show()
    }
    LaunchedEffect(block) {
        state.bind(block, host) { values, scenarios -> currentRestore(values, scenarios) }
        if (block != openedBlock) {
            openedBlock = block
            state.render()
        }
    }
    // A panel no longer shown lets the registry evict its model, as on the web.
    DisposableEffect(state) {
        state.attached++
        onDispose { state.attached-- }
    }
    ReplyWorkspaceTicks(state.delay, visible && !state.requesting) {
        state.act("tick")
    }

    Box(Modifier.fillMaxWidth()) {
        WorkspacePanelContent(state, block) { visible = it }
        WorkspaceAnnouncements(state)
    }
}

/** The callout shown when the workspace program cannot run, and its announcement. */
private const val Unavailable = "Espace de travail indisponible. Le bloc reste utilisable."

/** What the panel's message region says, and whether it interrupts. */
internal data class WorkspaceAnnouncement(val text: String, val assertive: Boolean)

/**
 * As the web's `workspaceAnnouncement`: the program's message line ("Enregistré", a refusal, a
 * conflict) and, after a lost answer, the unknown-outcome notice just before its check button. A
 * danger line, an error or an unknown outcome is assertive; other outcomes are polite.
 */
internal fun workspaceAnnouncement(
    model: JsonObject,
    view: List<JsonObject>,
): WorkspaceAnnouncement {
    fun isLine(item: JsonObject?) = item != null && "name" !in item && "action" !in item
    val message = model.string("message")
    val line =
        if (message.isEmpty()) null
        else view.firstOrNull { isLine(it) && it.string("text") == message }
    val check = view.indexOfFirst { it.string("action") == "retry" }
    val unknown = view.getOrNull(check - 1)?.takeIf { check > 0 && isLine(it) }
    val text =
        listOf(if (message.isEmpty()) "" else message, unknown?.string("text").orEmpty())
            .filter(String::isNotEmpty)
            .joinToString("\n")
    val alert =
        message.isNotEmpty() &&
            (line?.string("tone") == "danger" || model.string("alert") == message)
    return WorkspaceAnnouncement(text, text.isNotEmpty() && (alert || unknown != null))
}

/**
 * Two live regions that stay composed, so TalkBack announces their changes (a node inserted with
 * its text is not announced), like the web's always-mounted regions: the wait while a request is in
 * flight, and the program's message line when it changes (see [workspaceAnnouncement]); the state a
 * panel opens with says nothing. Each node keeps a 1 dp size, since a node without size leaves the
 * accessibility tree, and they sit side by side so neither covers the other.
 */
/**
 * The text of a live region; an idle region has no description and is hidden, so TalkBack does not
 * stop on an empty node, while the node stays composed for its next change to be announced.
 */
private fun SemanticsPropertyReceiver.say(text: String) {
    if (text.isEmpty()) hideFromAccessibility() else contentDescription = text
}

@Composable
private fun WorkspaceAnnouncements(state: ReplyWorkspaceState) {
    val requesting = state.requesting
    val next =
        if (state.unavailable) WorkspaceAnnouncement(Unavailable, true)
        else workspaceAnnouncement(state.model, state.view)
    var announced by remember(state) { mutableStateOf("") }
    var assertive by remember(state) { mutableStateOf(false) }
    var spoken by remember(state) { mutableStateOf(next.text) }
    LaunchedEffect(state, next) {
        if (next.text == spoken) return@LaunchedEffect
        spoken = next.text
        assertive = next.assertive
        announced = next.text
    }
    Row {
        Box(
            Modifier.size(1.dp).semantics {
                liveRegion = LiveRegionMode.Polite
                say(if (requesting) "En attente de Cairn…" else "")
            }
        )
        Box(
            Modifier.size(1.dp).semantics {
                liveRegion = if (assertive) LiveRegionMode.Assertive else LiveRegionMode.Polite
                say(announced)
            }
        )
    }
}

@Composable
private fun WorkspacePanelContent(
    state: ReplyWorkspaceState,
    block: ReplyWorkspaceBlock,
    shown: (Boolean) -> Unit,
) {
    Column(
        Modifier.fillMaxWidth().onGloballyPositioned {
            shown(it.isAttached && !it.boundsInWindow().isEmpty)
        },
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        // A leading outcome such as "Enregistré" sits in the header row, as on the web.
        val headline =
            state.view.firstOrNull()?.takeIf {
                "name" !in it &&
                    "action" !in it &&
                    it.string("style") == "status" &&
                    it.string("card").isEmpty()
            }
        WorkspaceHeader(block.id, state.requesting, headline)
        if (state.unavailable) {
            // Announced by the panel's message region, which stays composed.
            ReplyCallout(Unavailable, replyPalette().peach, icon = "⛔")
            // The program runs again on request; an initial load that failed opens cleanly in one
            // tap, while a loaded or pending-check panel re-evaluates in place.
            ReplyButton(
                "Réessayer",
                {
                    if ("book" !in state.model && "retry" !in state.model) state.show()
                    else state.act("render")
                },
                icon = "↻",
                enabled = !state.requesting,
            )
        }

        // Every section is a keyed sibling, so a field keeps its composition, focus and keyboard
        // when the program inserts cards before it, as the web keeps its elements.
        val sections = workspaceSections(state.view.drop(if (headline != null) 1 else 0))
        for (section in sections) {
            key(section.key) {
                if (section.card.isEmpty()) WorkspaceItems(state, section.items, inCard = false)
                // The saved view is set apart by a dashed line, as on the web.
                else
                    ReplyCard(dashed = section.card == "saved") {
                        WorkspaceItems(state, section.items, inCard = true)
                    }
            }
        }
    }
}

/** A run of the workspace view drawn together, with an identity independent of its position. */
internal data class WorkspaceSection(
    val key: String,
    val kind: String,
    val card: String,
    val items: List<JsonObject>,
)

internal fun workspaceKind(item: JsonObject) =
    when {
        "action" in item -> if (item.string("style") == "tab") "tab" else "button"
        "name" in item -> "field"
        else -> "text"
    }

/**
 * Splits the view as the web does: consecutive items sharing a `card` form one card, consecutive
 * tabs or buttons share a row, and every field or line stands alone. A field never joins a card.
 * Keys name what a section holds (its card, its field, its first action or its text), never its
 * index, so inserting sections before a field leaves the field's key unchanged.
 */
internal fun workspaceSections(view: List<JsonObject>): List<WorkspaceSection> {
    val sections = mutableListOf<WorkspaceSection>()
    val seen = mutableMapOf<String, Int>()
    fun unique(base: String): String {
        val count = seen.getOrDefault(base, 0)
        seen[base] = count + 1
        return if (count == 0) base else "$base#$count"
    }
    for (item in view) {
        val kind = workspaceKind(item)
        val card = if (kind == "field") "" else item.string("card")
        val last = sections.lastOrNull()
        if (
            last != null &&
                last.card == card &&
                (card.isNotEmpty() || (kind in setOf("tab", "button") && last.kind == kind))
        ) {
            sections[sections.lastIndex] = last.copy(items = last.items + item)
            continue
        }

        val base =
            when {
                card.isNotEmpty() -> "card:$card"
                kind == "field" -> "field:${item.string("name")}"
                kind == "tab" -> "tabs"
                kind == "button" -> "buttons:${item.string("action")}"
                else -> "text:${item.string("style")}:${item.string("text")}"
            }
        sections += WorkspaceSection(unique(base), kind, card, listOf(item))
    }
    return sections
}

/**
 * The 🧭 badge, the title, the leading outcome as a pill and, while a request is in flight, the
 * announced wait.
 */
@Composable
private fun WorkspaceHeader(id: String, requesting: Boolean, headline: JsonObject?) {
    val palette = replyPalette()
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            ReplyBadge("🧭")
            Column {
                Text(
                    "Espace de travail",
                    Modifier.semantics { heading() },
                    style = replyHeading(16),
                    color = palette.ink,
                )
                Text(
                    "Bloc · $id",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.muted,
                )
            }
        }
        if (headline != null)
            SelectionContainer {
                ReplyPill(
                    headline.string("text"),
                    palette.tone(headline.string("tone")) ?: palette.mint,
                    icon = headline.string("icon"),
                )
            }
        // Only a request in flight shows the wait; an evaluation is too short. The pill keeps
        // full contrast: like the web, it does not pulse. The panel's busy region, always
        // composed, names and announces it.
        if (requesting) {
            ReplyPill(
                "En attente de Cairn…",
                palette.sun,
                Modifier.clearAndSetSemantics {},
                icon = "⏳",
            )
        }
    }
}

/** Draws a run of view items: segmented tabs, wrapped button rows, fields and styled text. */
@Composable
private fun WorkspaceItems(state: ReplyWorkspaceState, items: List<JsonObject>, inCard: Boolean) {
    // Consecutive buttons share a wrapping row so the panel stays compact on small phones.
    val groups = mutableListOf<MutableList<JsonObject>>()
    for (item in items) {
        val last = groups.lastOrNull()
        val run = workspaceKind(item) in listOf("tab", "button")
        if (last != null && run && workspaceKind(last.first()) == workspaceKind(item))
            last.add(item)
        else groups.add(mutableListOf(item))
    }
    groups.forEach { group ->
        val first = group.first()
        when (workspaceKind(first)) {
            "tab" ->
                ReplySegmented(Modifier.fillMaxWidth()) {
                    group.forEach { item ->
                        ReplyChoice(
                            item.string("text"),
                            item.flag("selected"),
                            { state.act(item.string("action")) },
                            enabled = !state.requesting,
                            segmented = true,
                            tab = true,
                            icon = item.string("icon"),
                        )
                    }
                }
            "button" ->
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(0.dp),
                ) {
                    group.forEach { WorkspaceButton(state, it) }
                }
            "field" -> key(first.string("name")) { WorkspaceField(state, first) }
            else -> WorkspaceLine(first, inCard)
        }
    }
}

@Composable
private fun WorkspaceLine(item: JsonObject, inCard: Boolean) {
    val palette = replyPalette()
    val text = item.string("text")
    val icon = item.string("icon")
    val tone = palette.tone(item.string("tone"))
    val small = MaterialTheme.typography.bodySmall
    when (item.string("style")) {
        "status" -> SelectionContainer { ReplyPill(text, tone ?: palette.mint, icon = icon) }
        "chip" -> SelectionContainer { ReplyPill(text, tone ?: palette.sky, icon = icon) }
        "callout" -> SelectionContainer { ReplyCallout(text, tone ?: palette.lilac, icon = icon) }
        "title" ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (icon.isNotEmpty()) ReplyIcon(icon)
                SelectionContainer {
                    Text(
                        text,
                        Modifier.semantics { heading() },
                        style = replyHeading(15),
                        color = palette.ink,
                    )
                }
            }
        "meta" ->
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                if (icon.isNotEmpty()) ReplyIcon(icon, style = small)
                SelectionContainer { Text(text, style = small, color = palette.muted) }
            }
        "note" ->
            SelectionContainer {
                Text(
                    text,
                    Modifier.fillMaxWidth()
                        .background(if (inCard) palette.surface else palette.inset, ReplyFieldShape)
                        .border(1.dp, palette.line, ReplyFieldShape)
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    style = small,
                    color = palette.ink,
                )
            }
        "code",
        "added",
        "removed" -> {
            val box =
                when (item.string("style")) {
                    "added" -> palette.mint
                    "removed" -> palette.peach
                    else -> ReplyTone(if (inCard) palette.surface else palette.inset, palette.ink)
                }
            SelectionContainer {
                Text(
                    text,
                    Modifier.fillMaxWidth()
                        .background(box.background, ReplyFieldShape)
                        .border(1.dp, palette.line, ReplyFieldShape)
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                    fontFamily = FontFamily.Monospace,
                    style = small,
                    color = box.ink,
                )
            }
        }
        "bubble",
        "decision" -> WorkspaceBubble(item, inCard)
        else -> SelectionContainer { Text(text, style = small, color = palette.ink) }
    }
}

/**
 * A comment or decision: the author's avatar, then the bubble with its details line. A decision is
 * a mint bubble; a resolved comment (tone `ok`) keeps the plain bubble with a mint border.
 */
@Composable
private fun WorkspaceBubble(item: JsonObject, inCard: Boolean) {
    val palette = replyPalette()
    val who = item.string("who")
    val meta = item.string("meta")
    val decision = item.string("style") == "decision"
    val resolved = !decision && item.string("tone") == "ok"
    val mintBorder = if (palette.dark) Color(0xFF2C6B4C) else Color(0xFF9FD9B8)
    val shape = RoundedCornerShape(4.dp, 16.dp, 16.dp, 16.dp)
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        ReplyAvatar(who)
        Column(
            Modifier.weight(1f, fill = false)
                .background(
                    when {
                        decision -> palette.mint.background
                        inCard -> palette.surface
                        else -> palette.inset
                    },
                    shape,
                )
                .border(
                    if (decision) 1.5.dp else 1.dp,
                    if (decision || resolved) mintBorder else palette.line,
                    shape,
                )
                .padding(horizontal = 12.dp, vertical = 9.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            if (decision)
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    ReplyIcon(
                        item.string("icon").ifEmpty { "✅" },
                        style = MaterialTheme.typography.labelSmall,
                    )
                    Text(
                        "DÉCISION",
                        color = palette.mint.ink,
                        style =
                            MaterialTheme.typography.labelSmall.copy(
                                fontWeight = FontWeight.ExtraBold,
                                letterSpacing = 0.6.sp,
                            ),
                    )
                }
            if (who.isNotEmpty() || meta.isNotEmpty())
                SelectionContainer {
                    Text(
                        buildAnnotatedString {
                            if (who.isNotEmpty())
                                withStyle(
                                    SpanStyle(fontWeight = FontWeight.Bold, color = palette.ink)
                                ) {
                                    append(who)
                                }
                            if (who.isNotEmpty() && meta.isNotEmpty()) append(" · ")
                            if (meta.isNotEmpty()) append(meta)
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.muted,
                    )
                }
            SelectionContainer {
                Text(
                    item.string("text"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.ink,
                )
            }
        }
    }
}

@Composable
private fun WorkspaceButton(state: ReplyWorkspaceState, item: JsonObject) {
    val action = item.string("action")
    val label = item.string("text")
    val symbolic = label.none { it.isLetterOrDigit() }
    val modifier =
        if (symbolic)
            Modifier.semantics {
                contentDescription =
                    when {
                        action == "desc" && label == "↓" -> "Ordre décroissant · inverser"
                        action == "desc" -> "Ordre croissant · inverser"
                        else -> action
                    }
            }
        else Modifier
    val style =
        when (item.string("style")) {
            "primary" -> ReplyButtonStyle.Primary
            "danger" -> ReplyButtonStyle.Danger
            "quiet" -> ReplyButtonStyle.Quiet
            "chip" -> ReplyButtonStyle.Chip
            else ->
                if (action == "confirm") ReplyButtonStyle.Primary else ReplyButtonStyle.Secondary
        }
    ReplyButton(
        if (symbolic) "" else label,
        { state.act(action) },
        modifier,
        style = style,
        icon = if (symbolic) label else item.string("icon"),
        enabled = !state.requesting,
    )
}

@Composable
private fun WorkspaceField(state: ReplyWorkspaceState, item: JsonObject) {
    val name = item.string("name")
    val limit = item.number("limit")?.toInt()?.coerceAtLeast(1) ?: 160
    val multiline = item.flag("multiline")
    OutlinedTextField(
        value = state.form(name),
        onValueChange = { state.edit(name, it.replyPrefix(limit)) },
        modifier = Modifier.fillMaxWidth(),
        label = { Text(item.string("text")) },
        singleLine = !multiline,
        minLines = if (multiline) 2 else 1,
        maxLines = if (multiline) 8 else 1,
        shape = ReplyFieldShape,
        colors = replyFieldColors(),
    )
}
