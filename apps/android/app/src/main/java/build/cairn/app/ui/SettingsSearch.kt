package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.data.*
import java.text.Normalizer
import java.util.Locale

internal data class SettingsSearchEntry(
    val title: String,
    val detail: String,
    val route: String,
    val icon: ImageVector,
    val ownerOnly: Boolean = false,
    val keywords: String = "",
)

private val AllSettingsSearchEntries =
    listOf(
        SettingsSearchEntry(
            title = "Agents",
            detail = "Liste et édition des agents",
            route = "agents",
            icon = CairnIcons.Spark,
            keywords = "ia assistant modele",
        ),
        SettingsSearchEntry(
            title = "Projets",
            detail = "Espace · Dépôts autorisés",
            route = "projects",
            icon = CairnIcons.Folder,
            keywords = "git github repo",
        ),
        SettingsSearchEntry(
            title = "Skills",
            detail = "Espace · Compétences partagées",
            route = "skills",
            icon = CairnIcons.Book,
            keywords = "competences instructions",
        ),
        SettingsSearchEntry(
            title = "Comptes IA",
            detail = "Espace › Connexions · Codex, Claude Code, OpenCode, Antigravity",
            route = connectionsRoute(ConnectionKind.Accounts),
            icon = CairnIcons.Bolt,
            ownerOnly = true,
            keywords = "connexions quota comptes fournisseurs claude codex opencode antigravity",
        ),
        SettingsSearchEntry(
            title = "Plugins",
            detail = "Espace › Connexions · Discord, GitHub, Gmail, 1Password",
            route = "plugins",
            icon = CairnIcons.Layers,
            ownerOnly = true,
            keywords = "discord github gmail 1password",
        ),
        SettingsSearchEntry(
            title = "Serveurs MCP",
            detail = "Espace › Connexions · Outils et connexions MCP",
            route = "mcps",
            icon = CairnIcons.Hub,
            ownerOnly = true,
            keywords = "oauth outils serveurs",
        ),
        SettingsSearchEntry(
            title = "Machines",
            detail = "Espace · Machines d’exécution",
            route = "nodes",
            icon = CairnIcons.Server,
            ownerOnly = true,
            keywords = "nœuds noeuds nodes serveurs natif vm",
        ),
        SettingsSearchEntry(
            title = "Agents de code",
            detail = "Réglages › Installation",
            route = "settings/coding-agents",
            icon = CairnIcons.Code,
            ownerOnly = true,
            keywords = "configuration defaut claude codex opencode antigravity natif",
        ),
        SettingsSearchEntry(
            title = "Mode Plan dans le chat",
            detail = "Réglages › Agents de code",
            route = "settings/coding-agents",
            icon = CairnIcons.Code,
            ownerOnly = true,
            keywords = "plan composeur",
        ),
        SettingsSearchEntry(
            title = "Stockage par tâche",
            detail = "Réglages › Stockage et nettoyage · Limite disque",
            route = "settings/storage",
            icon = CairnIcons.Hourglass,
            ownerOnly = true,
            keywords = "disque gio limite espace",
        ),
        SettingsSearchEntry(
            title = "Nettoyage automatique",
            detail = "Réglages › Stockage et nettoyage · Environnements inactifs",
            route = "settings/storage",
            icon = CairnIcons.Hourglass,
            ownerOnly = true,
            keywords = "inactivite reserve expiration retention",
        ),
        SettingsSearchEntry(
            title = "Adresse web",
            detail = "Réglages › Installation · Sous-domaine",
            route = "settings/address",
            icon = CairnIcons.External,
            ownerOnly = true,
            keywords = "url domaine sous-domaine lien",
        ),
        SettingsSearchEntry(
            title = "Serveur",
            detail = "Réglages › Installation · Version et dossiers",
            route = "settings/server",
            icon = CairnIcons.Server,
            ownerOnly = true,
            keywords = "version concurrence commit racines",
        ),
        SettingsSearchEntry(
            title = "Assistants et jetons",
            detail = "Réglages › Accès · OAuth, adresse MCP, jetons personnels",
            route = "settings/access",
            icon = CairnIcons.Key,
            ownerOnly = true,
            keywords = "acces jeton token oauth client mcp",
        ),
        SettingsSearchEntry(
            title = "Journal d’audit",
            detail = "Réglages › Accès · Ce qui a été fait",
            route = "settings/audit",
            icon = CairnIcons.Log,
            ownerOnly = true,
            keywords = "historique evenements actions",
        ),
        SettingsSearchEntry(
            title = "Autoriser un assistant",
            detail = "Réglages › Assistants et jetons",
            route = "authorize",
            icon = CairnIcons.Shield,
            ownerOnly = true,
            keywords = "consentement oauth lien",
        ),
        SettingsSearchEntry(
            title = "Compte Cairn",
            detail = "Réglages · E-mail, passkeys, Google, GitHub",
            route = "settings/account",
            icon = CairnIcons.Key,
            keywords = "email passkey google github connexion securite",
        ),
        SettingsSearchEntry(
            title = "Notifications",
            detail = "Réglages › Cet appareil · Notifications push",
            route = "settings/notifications",
            icon = CairnIcons.Bell,
            keywords = "push alertes android",
        ),
        SettingsSearchEntry(
            title = "Apparence",
            detail = "Réglages › Cet appareil · Thème système, clair ou sombre",
            route = "settings/appearance",
            icon = CairnIcons.Contrast,
            keywords = "theme clair sombre dark light systeme",
        ),
        SettingsSearchEntry(
            title = "Mises à jour et diagnostic",
            detail = "Réglages › Cet appareil · Version APK et performances",
            route = "settings/app",
            icon = CairnIcons.DeviceUpdate,
            keywords = "update apk version performances rapport telemetrie",
        ),
    )

private fun normalizeSearchText(value: String): String =
    Normalizer.normalize(value, Normalizer.Form.NFD)
        .replace(Regex("\\p{InCombiningDiacriticalMarks}+"), "")
        .lowercase(Locale.ROOT)
        .replace("œ", "oe")
        .replace("æ", "ae")
        .replace('’', '\'')

internal fun filterSettingsSearch(
    query: String,
    isOwner: Boolean,
    webAddress: Boolean = true,
): List<SettingsSearchEntry> {
    val allowed = AllSettingsSearchEntries.filter {
        (isOwner || !it.ownerOnly) && (webAddress || it.route != "settings/address")
    }
    val normalized = normalizeSearchText(query.trim())
    if (normalized.isEmpty()) return allowed.take(6)
    val terms = normalized.split(Regex("\\s+")).filter { it.isNotEmpty() }
    return allowed.filter { entry ->
        val haystack = normalizeSearchText("${entry.title} ${entry.detail} ${entry.keywords}")
        terms.all { it in haystack }
    }
}

/** Focused native search screen for jumping directly to any setting or workspace section. */
@Composable
fun SettingsSearchScreen(
    vm: CairnViewModel,
    state: Workspace,
    open: (String) -> Unit,
    back: () -> Unit,
) {
    var query by rememberSaveable { mutableStateOf("") }
    var showAppearance by rememberSaveable { mutableStateOf(false) }
    val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val webAddress = hasWebAddress(state)
    val results =
        remember(query, state.isOwner, webAddress) {
            filterSettingsSearch(query, state.isOwner, webAddress)
        }

    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }

    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            RoundAction("Retour", CairnIcons.Back, onClick = back)
            Row(
                Modifier.weight(1f)
                    .heightIn(min = 52.dp)
                    .clip(CircleShape)
                    .background(MaterialTheme.colorScheme.surface)
                    .border(1.5.dp, MaterialTheme.colorScheme.primary, CircleShape)
                    .padding(start = 16.dp, end = if (query.isEmpty()) 16.dp else 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Icon(
                    CairnIcons.Search,
                    null,
                    Modifier.size(18.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
                BasicTextField(
                    value = query,
                    onValueChange = { query = it.take(120) },
                    singleLine = true,
                    keyboardOptions = InputKeyboards.Search,
                    keyboardActions = KeyboardActions(onSearch = { keyboard?.hide() }),
                    textStyle =
                        MaterialTheme.typography.bodyLarge.copy(
                            color = MaterialTheme.colorScheme.onSurface
                        ),
                    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                    modifier =
                        Modifier.weight(1f)
                            .padding(vertical = 8.dp)
                            .focusRequester(focus)
                            .testTag("settings-search-input"),
                    decorationBox = { inner ->
                        Box(contentAlignment = Alignment.CenterStart) {
                            if (query.isEmpty()) {
                                Text(
                                    "Rechercher un réglage…",
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            inner()
                        }
                    },
                )
                if (query.isNotEmpty()) {
                    IconButton(onClick = { query = "" }) {
                        Icon(
                            CairnIcons.Close,
                            "Effacer la recherche",
                            Modifier.size(18.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
            Spacer(Modifier.width(4.dp))
        }

        Column(
            Modifier.weight(1f)
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .wrapContentWidth(Alignment.Start)
                .widthIn(max = 760.dp)
                .fillMaxWidth()
                .padding(horizontal = 20.dp)
                .padding(bottom = 24.dp)
        ) {
            if (results.isEmpty()) {
                Empty(
                    title = "Aucun réglage trouvé",
                    text = "Essayez un autre mot-clé (ex. thème, stockage, notifications).",
                )
            } else {
                SignalSection(if (query.isBlank()) "Accès rapides" else "Résultats")
                results.forEachIndexed { index, entry ->
                    if (index > 0) RowDivider()
                    SignalRow(entry.title, entry.detail, leading = { RowMark(entry.icon) }) {
                        if (entry.route == "settings/appearance") showAppearance = true
                        else open(entry.route)
                    }
                }
            }
        }
    }

    if (showAppearance) {
        AppearanceBottomSheet(
            currentTheme = theme,
            onSelect = { next ->
                vm.setTheme(next)
                showAppearance = false
            },
            onDismiss = { showAppearance = false },
        )
    }
}
