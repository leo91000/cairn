@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.ExperimentalFoundationApi::class,
)

package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.traversalIndex
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.R
import build.cairn.app.data.Project
import build.cairn.app.data.Workspace

internal const val ALL_PROJECTS = "Tous les projets"

/** The list scrolls behind the account, project filter, optional GitHub inbox and search. */
@Composable
internal fun FilHeader(
    state: Workspace,
    project: Project?,
    openConnection: () -> Unit,
    chooseProject: () -> Unit,
    search: () -> Unit,
    modifier: Modifier = Modifier,
    page: String = "Fil",
    github: @Composable () -> Unit = {},
) =
    SignalTopHeader(state, page, openConnection, search, modifier, github) {
        ProjectPill(project, page, chooseProject)
    }

/** Dock pages share the account, page [pill] and search controls. */
@Composable
internal fun SignalTopHeader(
    state: Workspace,
    page: String,
    openConnection: () -> Unit,
    search: () -> Unit,
    modifier: Modifier = Modifier,
    github: @Composable () -> Unit = {},
    pill: @Composable () -> Unit,
) {
    Row(
        modifier
            .fillMaxWidth()
            .testTag("${page.lowercase()}-header")
            // Drawn over the list, yet read before it.
            .semantics {
                isTraversalGroup = true
                traversalIndex = -1f
            }
            .padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        ConnectionAvatar(state, openConnection)
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) { pill() }
        github()
        RoundAction(
            "Rechercher",
            CairnIcons.Search,
            container = MaterialTheme.colorScheme.surface.copy(alpha = .93f),
            outlined = true,
            onClick = search,
        )
    }
}

/** The page's name with the project it is narrowed to. */
@Composable
internal fun ProjectPill(project: Project?, page: String = "Fil", choose: () -> Unit) =
    PagePill(
        page,
        project?.name ?: ALL_PROJECTS,
        "${page.lowercase()}-project",
        narrowed = project != null,
        dot = project?.let { identityColor(it.id) },
        choose,
    )

/** The page's name with the part of it that is shown, which a press changes. */
@Composable
internal fun PagePill(
    page: String,
    shown: String,
    tag: String,
    narrowed: Boolean,
    dot: Color?,
    choose: () -> Unit,
) {
    Surface(
        onClick = choose,
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surface.copy(alpha = .94f),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        shadowElevation = 2.dp,
        modifier =
            Modifier.testTag(tag).semantics(mergeDescendants = true) {
                heading()
                contentDescription = "$page · $shown"
            },
    ) {
        Row(
            Modifier.heightIn(min = 48.dp).padding(horizontal = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(page, style = MaterialTheme.typography.titleMedium)
            if (dot != null) Box(Modifier.size(8.dp).background(dot, CircleShape))
            Text(
                shown,
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleSmall,
                color =
                    if (narrowed) MaterialTheme.colorScheme.onSurface
                    else MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Icon(
                CairnIcons.Down,
                null,
                Modifier.size(16.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** The name of a dock page that has nothing to narrow. */
@Composable
internal fun TitlePill(page: String) {
    Surface(
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surface.copy(alpha = .94f),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        shadowElevation = 2.dp,
    ) {
        Box(
            Modifier.heightIn(min = 48.dp).padding(horizontal = 20.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                page,
                Modifier.semantics { heading() },
                style = MaterialTheme.typography.titleMedium,
            )
        }
    }
}

/** A pushed page that scrolls under its header. */
@Composable
internal fun SignalPage(
    title: String,
    back: () -> Unit,
    modifier: Modifier = Modifier,
    subtitle: String = "",
    action: @Composable () -> Unit = { Spacer(Modifier.size(48.dp)) },
    /** Between the parts of the page; rows bring their own. */
    spacing: androidx.compose.ui.unit.Dp = 0.dp,
    leading: @Composable (() -> Unit)? = null,
    scroll: androidx.compose.foundation.ScrollState = rememberScrollState(),
    /** Stays under the header while the page scrolls. */
    pinned: @Composable () -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    val bottom = LocalChatBottomInset.current
    // The dock floats over the page: a focused row must stay above it.
    val unobscured =
        rememberUnobscured(
            LocalBringIntoViewSpec.current,
            with(LocalDensity.current) { bottom.roundToPx() },
            0,
        )
    Column(modifier.fillMaxSize()) {
        SignalPageHeader(title, subtitle, back, leading, action)
        pinned()
        CompositionLocalProvider(LocalBringIntoViewSpec provides unobscured) {
            Column(
                Modifier.weight(1f)
                    .fillMaxWidth()
                    .verticalScroll(scroll)
                    .wrapContentWidth(Alignment.Start)
                    .widthIn(max = 760.dp)
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp)
                    .padding(top = 8.dp, bottom = bottom + 32.dp),
                verticalArrangement = Arrangement.spacedBy(spacing),
                content = content,
            )
        }
    }
}

/** The search a page opens from its header: always in view, and ready to type in. */
@Composable
internal fun PinnedSearch(label: String, value: String, change: (String) -> Unit) {
    val focus = remember { FocusRequester() }
    // A search brought back with its text, as after a rotation, does not reopen the keyboard.
    LaunchedEffect(Unit) { if (value.isEmpty()) focus.requestFocus() }
    SearchField(
        label,
        value,
        Modifier.padding(horizontal = 20.dp).padding(bottom = 6.dp).focusRequester(focus),
        change,
    )
}

/** A pushed page: the way back, its name with where it belongs, and what else it offers. */
@Composable
internal fun SignalPageHeader(
    title: String,
    subtitle: String = "",
    /** Absent where the page sits beside its list. */
    back: (() -> Unit)?,
    /** The mark of what the page is about. */
    leading: @Composable (() -> Unit)? = null,
    action: @Composable () -> Unit = { Spacer(Modifier.size(48.dp)) },
) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (back != null) RoundAction("Retour", CairnIcons.Back, onClick = back)
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            Surface(
                shape = RoundedCornerShape(24.dp),
                color = MaterialTheme.colorScheme.surface,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
                shadowElevation = 2.dp,
            ) {
                Row(
                    Modifier.heightIn(min = 48.dp)
                        .padding(
                            start = if (leading == null) 18.dp else 9.dp,
                            end = 18.dp,
                            top = 5.dp,
                            bottom = 5.dp,
                        ),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    leading?.invoke()
                    Column(
                        Modifier.weight(1f, fill = false),
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Text(
                            title,
                            Modifier.semantics { heading() },
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (subtitle.isNotBlank())
                            Text(
                                subtitle,
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                    }
                }
            }
        }
        action()
    }
}

/** The account's initial with the route to its installation. */
@Composable
private fun ConnectionAvatar(state: Workspace, open: () -> Unit) {
    val installation = state.installation ?: return
    val route = connectionRoute(installation, state.transportRoute)
    val several = state.session.installations.size > 1
    Box(
        Modifier.size(48.dp)
            .testTag("installation-header")
            // The connection dot overflows the circle, so only the ripple is bounded by it.
            .clickable(
                interactionSource = null,
                indication = ripple(bounded = false, radius = 24.dp),
                onClickLabel = if (several) "Choisir une installation" else "Voir la connexion",
                role = Role.Button,
                onClick = open,
            )
            .semantics { contentDescription = installationDescription(installation.name, route) },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(44.dp)
                .background(MaterialTheme.colorScheme.primaryContainer, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                initial(state.session.account?.email.orEmpty().substringBefore('@')),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
                color = MaterialTheme.colorScheme.onPrimaryContainer,
            )
        }
        Box(
            Modifier.align(Alignment.BottomEnd)
                .background(MaterialTheme.colorScheme.background, CircleShape)
                .padding(2.5.dp)
        ) {
            ConnectionDot(route, Modifier.size(10.dp), description = null)
        }
    }
}

/** One chip per kind of conversation present; the whole list when none is chosen. */
@Composable
internal fun FilFilters(
    sections: List<FeedSection>,
    selected: FeedSectionKind?,
    select: (FeedSectionKind?) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .testTag("fil-filters")
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        SignalChip("Tout", selected == null) { select(null) }
        sections.forEach { section ->
            SignalChip(section.kind.label, selected == section.kind, section.items.size) {
                select(section.kind)
            }
        }
    }
}

/** Nothing asks for the reader and no agent is working. */
@Composable
internal fun FilCalm(empty: Boolean, agent: String?, oneProject: Boolean = false) {
    Row(
        Modifier.widthIn(max = 760.dp)
            .fillMaxWidth()
            .testTag("fil-calm")
            .padding(start = 20.dp, end = 12.dp, top = 8.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                "Tout est\nen équilibre",
                Modifier.semantics {
                    heading()
                    contentDescription = "Tout est en équilibre"
                },
                style = MaterialTheme.typography.headlineLarge,
            )
            Text(
                when {
                    !empty -> "Rien ne vous attend."
                    oneProject -> "Aucune conversation dans ce projet."
                    agent != null -> "Confiez une première tâche à $agent."
                    else -> "Aucune conversation pour l’instant."
                },
                Modifier.padding(top = 6.dp),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        // Large text needs the whole width to keep its words in one piece.
        if (LocalDensity.current.fontScale < 1.5f)
            Image(
                painterResource(R.drawable.ic_cairn),
                null,
                Modifier.size(112.dp).clip(RoundedCornerShape(24.dp)),
                contentScale = CairnStones,
            )
    }
}

/** The launcher artwork keeps a wide safe margin: draw the stones at the size of their box. */
private val CairnStones =
    object : ContentScale {
        override fun computeScaleFactor(
            srcSize: androidx.compose.ui.geometry.Size,
            dstSize: androidx.compose.ui.geometry.Size,
        ) =
            (dstSize.minDimension / srcSize.minDimension * 2f).let {
                androidx.compose.ui.layout.ScaleFactor(it, it)
            }
    }

@Composable
internal fun FilProjectSheet(
    projects: List<Project>,
    selected: String?,
    counts: Map<String, Int>,
    close: () -> Unit,
    choose: (String?) -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        modifier = Modifier.testTag("fil-projects"),
    ) {
        Column(
            Modifier.verticalScroll(rememberScrollState())
                .padding(start = 20.dp, end = 20.dp, bottom = 24.dp)
        ) {
            Text(
                "Afficher un projet",
                Modifier.padding(bottom = 8.dp).semantics { heading() },
                style = MaterialTheme.typography.titleLarge,
            )
            ProjectChoice(
                ALL_PROJECTS,
                CairnIcons.Layers,
                null,
                counts.values.sum(),
                selected == null,
            ) {
                choose(null)
            }
            projects.forEach { project ->
                HorizontalDivider(
                    Modifier.padding(start = 52.dp),
                    color = MaterialTheme.colorScheme.outlineVariant,
                )
                ProjectChoice(
                    project.name,
                    CairnIcons.Folder,
                    identityColor(project.id),
                    counts[project.id] ?: 0,
                    selected == project.id,
                ) {
                    choose(project.id)
                }
            }
        }
    }
}

@Composable
private fun ProjectChoice(
    name: String,
    icon: ImageVector,
    tint: Color?,
    count: Int,
    selected: Boolean,
    choose: () -> Unit,
) {
    val color = tint ?: MaterialTheme.colorScheme.onSurfaceVariant
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 60.dp)
            .selectable(selected, role = Role.RadioButton, onClick = choose)
            .padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(40.dp).background(color.copy(alpha = .12f), RoundedCornerShape(12.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(icon, null, Modifier.size(20.dp), tint = color)
        }
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            Text(
                name,
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                when (count) {
                    0 -> "Rien en cours"
                    1 -> "1 conversation à suivre"
                    else -> "$count conversations à suivre"
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (selected)
            Icon(
                CairnIcons.Check,
                null,
                Modifier.size(20.dp),
                tint = MaterialTheme.colorScheme.primary,
            )
    }
}
