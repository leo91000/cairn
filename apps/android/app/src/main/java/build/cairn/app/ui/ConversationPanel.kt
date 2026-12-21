package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.List
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.Deliverable
import build.cairn.app.data.fileSize
import build.cairn.app.data.path
import build.cairn.contracts.TimelineContent
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

private val githubOrigin =
    Regex("""(?:(?:https?|ssh|git)://github\.com/|github\.com:)([\w-]+)/([\w.-]+?)(?:\.git)?/?""")

internal fun projectEditorUrl(origin: String): String? {
    val (owner, repository) = githubOrigin.matchEntire(origin)?.destructured ?: return null
    if (repository == "." || repository == "..") return null
    return "https://vscode.dev/github/$owner/$repository"
}

private data class Prompt(val key: String, val label: String, val time: Long)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ConversationPanel(
    project: String?,
    origin: String?,
    files: List<Deliverable>,
    timeline: List<TimelineEntry>,
    more: Boolean,
    loading: Boolean,
    failed: Boolean,
    load: () -> Unit,
    close: () -> Unit,
    openFiles: () -> Unit,
    jump: (String) -> Unit,
    executionInfo: @Composable () -> Unit = {},
    node: @Composable () -> Unit = {},
    delegated: Boolean = false,
    summary: @Composable () -> Unit = {},
    management: @Composable (() -> Unit)? = null,
) {
    var managing by rememberSaveable { mutableStateOf(false) }
    var expanded by rememberSaveable { mutableStateOf(false) }
    val prompts =
        remember(timeline) {
            timeline.asReversed().mapNotNull { item ->
                val card = item.card ?: return@mapNotNull null
                val message = card.content as? TimelineContent.A ?: return@mapNotNull null
                Prompt(
                    item.key,
                    card.messageText().trim().ifEmpty { "Pièce jointe" },
                    message.sentAt,
                )
            }
        }
    var query by rememberSaveable { mutableStateOf("") }
    val day = remember {
        DateTimeFormatter.ofPattern("d MMM yyyy").withZone(ZoneId.systemDefault())
    }
    val clock = remember {
        DateTimeFormatter.ofPattern("HH:mm").withZone(ZoneId.systemDefault())
    }
    val groups =
        remember(prompts, query, day) {
            val term = query.trim()
            prompts
                .filter { it.label.contains(term, ignoreCase = true) }
                .groupBy { day.format(Instant.ofEpochMilli(it.time)) }
        }
    val openArtifact = LocalArtifactLinks.current
    val currentJump by rememberUpdatedState(jump)
    val list = rememberLazyListState()
    ChatDrawer(left = false, title = "Conversation", close = close) { dismiss ->
        if (managing && management != null) {
            androidx.activity.compose.BackHandler { managing = false }
            Row(
                Modifier.fillMaxWidth().padding(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                ActionIcon("Retour au panneau", CairnIcons.Back) { managing = false }
                Text(
                    "Gérer la conversation",
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.titleMedium,
                )
                ActionIcon("Fermer le panneau", Icons.Default.Close) { dismiss {} }
            }
            HorizontalDivider()
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(12.dp)) {
                management()
            }
            return@ChatDrawer
        }
        Row(
            Modifier.fillMaxWidth().padding(start = 18.dp, end = 8.dp, top = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.weight(1f)) {
                if (!project.isNullOrBlank()) PanelProject(project, origin?.let(::projectEditorUrl))
                else
                    Text(
                        if (delegated) "Tâche déléguée" else "Conversation",
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.primary,
                    )
            }
            ActionIcon("Fermer le panneau", Icons.Default.Close) { dismiss {} }
        }
        DrawerList(
            tag = "conversation-panel",
            modifier = Modifier.padding(horizontal = 16.dp),
            footer = {
                Column(
                    Modifier.fillMaxWidth()
                        .heightIn(max = 170.dp)
                        .verticalScroll(rememberScrollState())
                ) {
                    HorizontalDivider()
                    node()
                    if (management != null)
                        Row(
                            Modifier.fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .clickable { managing = true }
                                .heightIn(min = 52.dp)
                                .padding(horizontal = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(Icons.Default.Settings, null, Modifier.size(18.dp))
                            Text(
                                "Gérer la conversation",
                                Modifier.weight(1f).padding(start = 12.dp),
                                style = MaterialTheme.typography.labelLarge,
                            )
                            Icon(Icons.Default.KeyboardArrowRight, null)
                        }
                }
            },
            state = list,
            contentPadding = PaddingValues(vertical = 8.dp),
        ) {
            item { Column(verticalArrangement = Arrangement.spacedBy(10.dp)) { summary() } }
            item { HorizontalDivider(Modifier.padding(vertical = 12.dp)) }
            item {
                Row(
                    Modifier.fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .clickable { expanded = !expanded }
                        .heightIn(min = 48.dp)
                        .padding(horizontal = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    DrawerMark(Icons.Default.List, MaterialTheme.colorScheme.primary)
                    Text("Aller à un message", Modifier.weight(1f).padding(start = 12.dp))
                    Text(
                        "${prompts.size}${if (more) "+" else ""}",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Icon(
                        Icons.Default.KeyboardArrowRight,
                        if (expanded) "Réduire" else "Développer",
                        Modifier.rotate(if (expanded) 90f else 0f),
                    )
                }
            }
            if (expanded) {
                item {
                    if (prompts.size > 5 || more || query.isNotEmpty())
                        OutlinedTextField(
                            value = query,
                            onValueChange = { query = it },
                            placeholder = { Text("Filtrer les messages") },
                            leadingIcon = { Icon(Icons.Default.Search, null) },
                            singleLine = true,
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
                        )
                }
                groups.forEach { (date, promptsOnDay) ->
                    item {
                        Row(
                            Modifier.padding(horizontal = 6.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Text(
                                date,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            HorizontalDivider(Modifier.weight(1f))
                        }
                    }
                    items(promptsOnDay, key = { it.key }) { prompt ->
                        Row(
                            Modifier.fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .clickable { dismiss { currentJump(prompt.key) } }
                                .heightIn(min = 48.dp)
                                .padding(vertical = 12.dp, horizontal = 6.dp),
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Spacer(
                                Modifier.padding(top = 7.dp)
                                    .size(6.dp)
                                    .background(MaterialTheme.colorScheme.primary, CircleShape)
                            )
                            Text(
                                prompt.label,
                                Modifier.weight(1f),
                                style = MaterialTheme.typography.bodyMedium,
                                maxLines = 3,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                clock.format(Instant.ofEpochMilli(prompt.time)),
                                Modifier.padding(top = 2.dp),
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
                if (groups.isEmpty())
                    item {
                        Text(
                            if (query.isBlank()) "Aucun message chargé."
                            else "Aucun résultat dans les messages chargés.",
                            Modifier.padding(12.dp),
                        )
                    }
                if (more)
                    item {
                        TextButton(
                            onClick = load,
                            enabled = !loading,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                when {
                                    loading -> "Chargement…"
                                    failed -> "Réessayer le chargement"
                                    else -> "Charger les messages précédents"
                                }
                            )
                        }
                    }
            }
            item { Column { executionInfo() } }
            if (files.isNotEmpty()) {
                item {
                    HorizontalDivider()
                    Row(
                        Modifier.fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .clickable { dismiss(openFiles) }
                            .heightIn(min = 48.dp)
                            .padding(horizontal = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(CairnIcons.Layers, null, Modifier.size(18.dp))
                        Text("Artifacts", Modifier.weight(1f).padding(start = 12.dp))
                        Text(
                            "Tout voir · ${files.size}",
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                items(files.take(3), key = { "artifact:${it.id}" }) { file ->
                    Row(
                        Modifier.fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .clickable { dismiss { openArtifact("/api" + file.path()) } }
                            .heightIn(min = 48.dp)
                            .padding(horizontal = 6.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        val tone =
                            when (file.name.substringAfterLast('.').lowercase()) {
                                "pdf" -> MaterialTheme.colorScheme.error
                                "csv",
                                "xlsx" -> signal.success
                                else -> MaterialTheme.colorScheme.primary
                            }
                        DrawerMark(CairnIcons.File, tone)
                        Text(
                            file.name,
                            Modifier.weight(1f),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(
                            fileSize(file.size),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun PanelProject(name: String, editor: String?) {
    val handler = LocalUriHandler.current
    var failed by remember(editor) { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(CairnIcons.Folder, null, Modifier.size(18.dp))
        Text(
            name,
            Modifier.weight(1f).padding(start = 8.dp),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (editor != null)
            TextButton(
                onClick = {
                    failed = runCatching { handler.openUri(editor) }.isFailure
                    if (!failed) Analytics.track("project_editor_opened")
                }
            ) {
                Text("VS Code Web ↗")
            }
    }
    if (failed) Text("Impossible d’ouvrir VS Code Web.", color = MaterialTheme.colorScheme.error)
}

@Composable
internal fun PanelStatus(
    agent: String,
    status: String,
    failed: Boolean,
    route: ConnectionRoute,
    installation: String?,
    context: String?,
) {
    // At large font sizes a token count can fill a whole line on its own.
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            ConnectionDot(
                route,
                description =
                    "Connexion : ${listOfNotNull(installation, route.label).joinToString(" · ")}",
            )
            Text(
                "$agent · $status",
                style = MaterialTheme.typography.labelMedium,
                color =
                    if (failed) MaterialTheme.colorScheme.error
                    else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (context != null)
            Text(
                "Contexte · $context",
                Modifier.testTag("menu-context"),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
    }
}

@Composable
internal fun RowScope.PanelShortcut(label: String, icon: ImageVector, action: () -> Unit) {
    Surface(
        onClick = action,
        modifier = Modifier.weight(1f),
        shape = RoundedCornerShape(14.dp),
        color = MaterialTheme.colorScheme.surfaceVariant,
    ) {
        Row(
            Modifier.heightIn(min = 48.dp).padding(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        ) {
            Icon(icon, null, Modifier.size(18.dp))
            Text(label, style = MaterialTheme.typography.labelMedium)
        }
    }
}

@Composable
internal fun DrawerMark(icon: ImageVector, color: Color) {
    Box(
        Modifier.size(36.dp).background(color.copy(alpha = .13f), RoundedCornerShape(12.dp)),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, null, Modifier.size(19.dp), tint = color)
    }
}
