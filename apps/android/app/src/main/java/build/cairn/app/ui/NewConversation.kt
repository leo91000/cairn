@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.graphics.Bitmap
import android.os.Build
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.data.Agent
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Chat
import build.cairn.app.data.ChatDraft
import build.cairn.app.data.ConversationTarget
import build.cairn.app.data.Project
import build.cairn.app.data.Workspace
import build.cairn.app.data.canUseAgent
import build.cairn.app.data.defaultAgent
import java.util.UUID
import kotlinx.coroutines.CancellationException

/** The latest distinct places the reader worked in, most recent first. */
internal fun recentTargets(
    chats: List<Chat>,
    agents: List<Agent>,
    projects: List<Project>,
    usable: List<String>?,
    current: ConversationTarget,
    limit: Int = 4,
): List<ConversationTarget> =
    chats
        .sortedByDescending { it.updatedAt }
        // An agent or a rule started the others, not the reader.
        .filter { it.requester == null && it.originRule == null }
        .map { ConversationTarget(it.agentId, it.projectId.orEmpty()) }
        .distinct()
        .filter { target ->
            val agent = agents.find { it.id == target.agent }
            target != current &&
                agent != null &&
                canUseAgent(usable, target.agent) &&
                (target.project.isEmpty() ||
                    (projects.any { it.id == target.project } && allows(agent, target.project)))
        }
        .take(limit)

internal fun allows(agent: Agent, project: String) =
    agent.access?.projects.let { it == null || project in it }

/** The project a conversation with [agentId] may start in: [project], else every allowed one. */
internal fun allowedProject(
    agents: List<Agent>,
    projects: List<Project>?,
    agentId: String,
    project: String,
): String {
    // Not loaded yet: the page checks the project once both lists are there.
    if (agents.isEmpty() || projects == null) return project
    val agent = agents.find { it.id == agentId }
    val allowed = projects.any { it.id == project } && agent != null && allows(agent, project)
    return if (allowed) project else ""
}

/**
 * The project a conversation is created in, as its page shows it: one deleted since means every
 * project, but one that is only not loaded yet is still the reader's choice.
 */
internal fun destination(projects: List<Project>?, project: String): String =
    if (projects == null || projects.any { it.id == project }) project else ""

/** Who starts a conversation in [project]: the default agent, else the first one allowed there. */
internal fun agentFor(agents: List<Agent>, usable: List<String>?, project: String): String {
    val default = defaultAgent(usable, agents)
    return agents
        .filter { canUseAgent(usable, it.id) && allows(it, project) }
        .let { allowed -> allowed.find { it.id == default } ?: allowed.firstOrNull() }
        ?.id ?: default
}

/** Who the Fil proposes a new task to, given the [shown] project. */
internal fun proposedAgent(state: Workspace, shown: String?): String =
    if (state.projects.any { it.id == shown })
        agentFor(state.agents, state.usableAgents, shown.orEmpty())
    else defaultAgent(state.usableAgents, state.agents)

/** The agents the app icon proposes: those last asked something, else the default one. */
internal fun shortcutAgents(chats: List<Chat>, state: Workspace, limit: Int = 3): List<Agent> {
    val recent =
        recentTargets(
                chats,
                state.agents,
                state.projects,
                state.usableAgents,
                ConversationTarget("", ""),
                limit = Int.MAX_VALUE,
            )
            .map { it.agent }
            .distinct()
    val usual = defaultAgent(state.usableAgents, state.agents)
    return recent
        .ifEmpty { listOf(usual) }
        .mapNotNull { id -> state.agents.find { it.id == id } }
        .take(limit)
}

private const val NEW_DRAFT = "new:"

/** An unsent first message keeps one key, whatever agent or project is then chosen for it. */
internal fun newDraftKey(id: String = UUID.randomUUID().toString()) = NEW_DRAFT + id

/** The draft a new conversation in [target] picks up again: the last one meant for that place. */
internal fun draftFor(
    drafts: Map<String, ChatDraft>,
    target: ConversationTarget,
    hasTools: (String) -> Boolean = { false },
): String? {
    val same = drafts.entries.filter { it.key.startsWith(NEW_DRAFT) && it.value.target == target }
    return (same.lastOrNull { it.value.kept || hasTools(it.key) } ?: same.lastOrNull())?.key
}

/** A page changes the writer, not the identity of the unsent message and its pending review. */
internal fun CairnViewModel.claimDraftPage(key: String, saved: String): String {
    val held = chatDrafts[key]
    val page = if (held?.page == null || held.page == saved) saved else UUID.randomUUID().toString()
    if (held?.target == null) discardComposerTools(key)
    chatDrafts[key] = (held ?: ChatDraft()).copy(page = page)
    return page
}

/**
 * The draft a new conversation page writes. An older page of the same draft may still be in the
 * back stack: once another page took the draft over, the older one starts again from it.
 */
@Composable
internal fun rememberNewDraft(
    vm: CairnViewModel,
    initialDraft: String,
    target: ConversationTarget,
): Pair<String, String> {
    // The page keeps its draft when the member's default agent loads after it.
    val key = rememberSaveable {
        initialDraft.ifEmpty {
            draftFor(vm.chatDrafts - vm.sendingDrafts, target, vm::hasComposerTools)
                ?: newDraftKey()
        }
    }
    var saved by rememberSaveable { mutableStateOf(UUID.randomUUID().toString()) }
    val page = remember(key, vm.draftRevision) { vm.claimDraftPage(key, saved) }
    SideEffect { saved = page }
    return key to page
}

/** An unsent first message and where the reader chose to start it. */
internal data class NewDraft(
    val key: String,
    val target: ConversationTarget,
    val draft: ChatDraft,
)

/**
 * Unsent first messages of the other new conversations. One meant for an agent the reader may no
 * longer use stays listed: its text opens with an agent they may use.
 */
internal fun otherNewDrafts(
    drafts: Map<String, ChatDraft>,
    currentKey: String,
    hasTools: (String) -> Boolean = { false },
): List<NewDraft> = drafts.mapNotNull { (key, draft) ->
    val target = draft.target
    if (
        !key.startsWith(NEW_DRAFT) ||
            key == currentKey ||
            (!draft.kept && !hasTools(key)) ||
            target == null
    )
        null
    else NewDraft(key, target, draft)
}

/** The choice open above the composer: one thing at a time. */
internal enum class TargetChoice {
    AGENT,
    PROJECT,
}

/** Above the composer: the open choice, else what the reader may want to pick up again. */
@Composable
internal fun NewConversationIntro(
    agents: List<Agent>,
    agent: String,
    projects: List<Project>,
    project: String,
    allProjects: List<Project>,
    recents: List<ConversationTarget>,
    drafts: List<NewDraft>,
    choosing: TargetChoice?,
    agentsKnown: Boolean,
    projectsKnown: Boolean,
    /** Reads again a list never read; true while the server cannot give it. */
    unavailable: @Composable () -> Boolean,
    enabled: Boolean,
    /** Another draft stays within reach even once this one has its conversation. */
    canOpenDraft: Boolean,
    chooseAgent: (String) -> Unit,
    chooseProject: (String) -> Unit,
    chooseRecent: (ConversationTarget) -> Unit,
    openDraft: (String) -> Unit,
) {
    fun projectName(id: String) =
        if (id.isEmpty()) ALL_PROJECTS else allProjects.find { it.id == id }?.name ?: "Projet"

    val moving = motionAllowed()
    AnimatedContent(
        choosing,
        Modifier.fillMaxWidth().testTag("new-conversation"),
        transitionSpec = {
            // A choice rises from its chip, and fades away in place.
            val opens = fadeIn(settle(moving)) + slideInVertically(settle(moving)) { it / 6 }
            val closes = fadeOut(settle(moving, QUICK_MS))
            opens togetherWith closes using SizeTransform(clip = false) { _, _ -> settle(moving) }
        },
        contentAlignment = Alignment.BottomCenter,
        label = "new conversation choice",
    ) { choice ->
        Column(
            Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (choice != null) {
                Surface(
                    Modifier.fillMaxWidth().testTag("new-conversation-target"),
                    shape = RoundedCornerShape(24.dp),
                    color = MaterialTheme.colorScheme.surfaceContainerHigh,
                    border =
                        BorderStroke(1.dp, MaterialTheme.colorScheme.primary.copy(alpha = 0.24f)),
                    shadowElevation = 4.dp,
                ) {
                    Column(Modifier.padding(16.dp)) {
                        if (choice == TargetChoice.AGENT) {
                            IntroTitle("À qui")
                            if (agents.isEmpty() && !agentsKnown)
                                Unlisted("Agents indisponibles.", unavailable())
                            LazyRow(
                                Modifier.padding(top = 10.dp),
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                items(agents, key = { it.id }) { item ->
                                    AgentTile(item, item.id == agent, enabled) {
                                        chooseAgent(item.id)
                                    }
                                }
                            }
                        } else {
                            IntroTitle("Dans quel projet", Modifier.padding(bottom = 4.dp))
                            if (!projectsKnown) Unlisted("Projets indisponibles.", unavailable())
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                SignalChip(ALL_PROJECTS, project.isEmpty()) {
                                    if (enabled) chooseProject("")
                                }
                                projects.forEach {
                                    SignalChip(
                                        it.name,
                                        project == it.id,
                                        leading = identityColor(it.id),
                                    ) {
                                        if (enabled) chooseProject(it.id)
                                    }
                                }
                            }
                        }
                    }
                }
                return@Column
            }

            if (drafts.isNotEmpty())
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    IntroTitle(if (drafts.size > 1) "Brouillons" else "Brouillon")
                    drafts.forEach { (key, target, draft) ->
                        val place =
                            listOfNotNull(
                                    agents.find { it.id == target.agent }?.name,
                                    projectName(target.project),
                                )
                                .joinToString(" · ")
                        DraftCard(
                            draft.text.trim().ifEmpty {
                                if (draft.attachments.isNotEmpty()) "Pièce jointe"
                                else "Brouillon à relire"
                            },
                            place,
                            canOpenDraft,
                        ) {
                            openDraft(key)
                        }
                    }
                }
            if (recents.isNotEmpty())
                Column {
                    IntroTitle("Récents", Modifier.padding(bottom = 4.dp))
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        recents.forEach { target ->
                            val name = agents.find { it.id == target.agent }?.name.orEmpty()
                            val place = projectName(target.project)
                            TargetChip(
                                description = "Récent : $name · $place",
                                enabled = enabled,
                                open = null,
                                onClick = { chooseRecent(target) },
                            ) {
                                AgentAvatar(name, target.agent, 24.dp)
                                Text(
                                    name,
                                    Modifier.widthIn(max = 144.dp),
                                    style = MaterialTheme.typography.labelLarge,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (target.project.isEmpty() || place != name) {
                                    Text(
                                        place,
                                        Modifier.widthIn(max = 160.dp),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                        }
                    }
                }
        }
    }
}

@Composable
private fun IntroTitle(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier.semantics { heading() },
        style = MaterialTheme.typography.titleSmall,
    )
}

@Composable
private fun DraftCard(text: String, place: String, enabled: Boolean, open: () -> Unit) {
    Surface(
        onClick = open,
        enabled = enabled,
        modifier = Modifier.fillMaxWidth().testTag("new-conversation-draft"),
        shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Row(
            Modifier.heightIn(min = 60.dp).padding(horizontal = 16.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Icon(CairnIcons.Pencil, null, Modifier.size(18.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    text,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    place,
                    style = MaterialTheme.typography.bodySmall,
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
    }
}

/** First line of a new conversation's composer: who gets the task, and where. */
@Composable
internal fun ComposerTarget(
    agentName: String,
    agent: String,
    projects: List<Project>?,
    chosen: String,
    open: TargetChoice?,
    enabled: Boolean,
    /** Where a keyboard goes back once a choice is made. */
    focus: (TargetChoice) -> FocusRequester,
    modifier: Modifier = Modifier,
    toggle: (TargetChoice) -> Unit,
) {
    Row(
        modifier
            .fillMaxWidth()
            .testTag("composer-target")
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        TargetChip(
            "Agent : $agentName",
            enabled,
            open == TargetChoice.AGENT,
            { toggle(TargetChoice.AGENT) },
            Modifier.focusRequester(focus(TargetChoice.AGENT)),
        ) {
            Chosen(agent to agentName) { (id, name) ->
                AgentAvatar(name, id, 24.dp)
                Text(
                    name,
                    Modifier.widthIn(max = 160.dp),
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        val place = destination(projects, chosen)
        val project = projects?.find { it.id == place }
        val projectName = project?.name ?: if (place.isEmpty()) ALL_PROJECTS else "Projet"
        TargetChip(
            "Projet : $projectName",
            enabled,
            open == TargetChoice.PROJECT,
            { toggle(TargetChoice.PROJECT) },
            Modifier.focusRequester(focus(TargetChoice.PROJECT)),
        ) {
            Chosen(Triple(place, project?.id, projectName)) { (place, known, name) ->
                Icon(
                    if (place.isEmpty()) CairnIcons.Layers else CairnIcons.Folder,
                    null,
                    Modifier.size(16.dp),
                    tint =
                        known?.let { identityColor(it) }
                            ?: MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    name,
                    Modifier.widthIn(max = 180.dp),
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

/** What a chip names, the chip following the length of another name. */
@Composable
private fun <T> Chosen(value: T, content: @Composable RowScope.(T) -> Unit) {
    val moving = motionAllowed()
    AnimatedContent(
        value,
        transitionSpec = {
            fadeIn(settle(moving)) togetherWith
                fadeOut(settle(moving, QUICK_MS)) using
                SizeTransform { _, _ -> settle(moving) }
        },
        contentAlignment = Alignment.CenterStart,
        label = "chosen target",
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            content(it)
        }
    }
}

@Composable
private fun TargetChip(
    description: String,
    enabled: Boolean,
    /** Null for a chip that applies its value instead of opening the choice. */
    open: Boolean?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable RowScope.() -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = CircleShape,
        color = androidx.compose.ui.graphics.Color.Transparent,
        modifier =
            modifier.heightIn(min = 48.dp).semantics {
                contentDescription = description
                if (open != null) stateDescription = if (open) "Choix ouvert" else "Choix fermé"
            },
    ) {
        Box(contentAlignment = Alignment.Center) {
            Surface(
                shape = CircleShape,
                color = colors.surface,
                border =
                    BorderStroke(1.dp, if (open == true) colors.primary else colors.outlineVariant),
            ) {
                Row(
                    Modifier.heightIn(min = 36.dp).padding(start = 7.dp, end = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    content()
                    if (open != null)
                        Icon(
                            if (open) CairnIcons.Up else CairnIcons.Down,
                            null,
                            Modifier.size(13.dp),
                            tint = colors.onSurfaceVariant,
                        )
                }
            }
        }
    }
}

// ---------- The page left behind, blurred under a new conversation ----------

/** Keeps one picture of the page a new conversation unfolds from. */
@Stable
internal class PageBackdrop(private val layer: GraphicsLayer) {
    var picture by mutableStateOf<ImageBitmap?>(null)
        private set

    private var requested by mutableStateOf(false)
    private var recorded by mutableStateOf(false)

    /** The back stack entry the picture was taken for. */
    private var owner: String? = null

    /** The next frame is kept; the page may already be leaving. */
    fun request() {
        owner = null
        picture = null
        recorded = false
        requested = Build.VERSION.SDK_INT >= 31
    }

    fun clear() {
        owner = null
        requested = false
        recorded = false
        picture = null
    }

    /** The first new conversation shown after a request keeps the picture, and no other. */
    fun shownBy(entry: String) {
        if (owner != null && owner != entry) clear()
        owner = entry
    }

    /** Another draft takes the place of the open one, over the same page. */
    fun handOver() {
        owner = null
    }

    val modifier = Modifier.drawWithContent {
        if (!requested || !drawContext.canvas.nativeCanvas.isHardwareAccelerated) {
            drawContent()
            return@drawWithContent
        }

        layer.record { this@drawWithContent.drawContent() }
        drawLayer(layer)
        requested = false
        recorded = true
    }

    @Composable
    fun Capture() {
        LaunchedEffect(recorded) {
            if (!recorded) return@LaunchedEffect

            // The picture is decoration: without it the page keeps its plain background.
            picture =
                try {
                    layer.toImageBitmap()
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    null
                }
            recorded = false
        }
    }
}

@Composable
internal fun rememberPageBackdrop(): PageBackdrop {
    val layer = rememberGraphicsLayer()
    val backdrop = remember(layer) { PageBackdrop(layer) }
    backdrop.Capture()
    return backdrop
}

internal val LocalPageBackdrop = compositionLocalOf<ImageBitmap?> { null }

@Composable
internal fun BlurredPage(visible: Boolean) {
    val picture = LocalPageBackdrop.current ?: return
    // A failed hardware capture can leave Compose's ImageBitmap without a native bitmap.
    val bitmap: Bitmap? = picture.asAndroidBitmap()
    if (bitmap == null || bitmap.isRecycled) return

    val alpha by animateFloatAsState(if (visible) .45f else 0f, label = "page backdrop")
    if (alpha == 0f) return

    Canvas(
        Modifier.fillMaxSize()
            .testTag("page-backdrop")
            .graphicsLayer { this.alpha = alpha }
            .blur(18.dp)
    ) {
        if (!bitmap.isRecycled) drawImage(picture)
    }
}
