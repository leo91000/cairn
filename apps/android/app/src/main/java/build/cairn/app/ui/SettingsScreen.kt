package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.BuildConfig
import build.cairn.app.data.*
import build.cairn.contracts.AuditEntry
import build.cairn.contracts.GetInstallationSettingsInput
import build.cairn.contracts.InstallationSettings
import build.cairn.contracts.ListAuditInput
import build.cairn.contracts.getInstallationSettings
import build.cairn.contracts.listAudit
import java.text.Normalizer
import java.util.Locale
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put

/**
 * Installation configuration screen: coding-agent defaults, Plan mode, storage, retention and
 * server info.
 */
@Composable
fun SettingsScreen(vm: CairnViewModel, state: Workspace, navigate: (String) -> Unit = {}) {
    if (!state.isOwner) {
        AppDiagnosticsScreen(vm)
        return
    }
    var settings by remember { mutableStateOf<InstallationSettings?>(null) }
    Poll("settings-config", 30_000) {
        try {
            settings = vm.api.getInstallationSettings(GetInstallationSettingsInput())
        } catch (e: Exception) {
            vm.report(e)
        }
    }
    Page {
        Heading("Configuration", "Réglages de l’installation active.")

        InstallationSubdomain(state, vm::setInstallationSubdomain)

        SettingsSection("Comportement des agents") {
            SettingsRow(
                title = "Configuration des agents de code",
                subtitle = "Valeurs natives par défaut héritées par chaque agent.",
                icon = CairnIcons.Code,
                tone = SettingsTone.PRIMARY,
                position = SettingsRowPosition.SINGLE,
                showChevron = false,
                footer = {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        codingAgents.chunked(2).forEach { pair ->
                            Row(
                                Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                pair.forEach { agent ->
                                    Surface(
                                        onClick = {
                                            navigate("coding-agent-configuration/${agent.provider}")
                                        },
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(12.dp),
                                        color = MaterialTheme.colorScheme.surfaceVariant,
                                    ) {
                                        Row(
                                            Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            Text(
                                                providerLabel(agent.provider),
                                                modifier = Modifier.weight(1f),
                                                style = MaterialTheme.typography.labelLarge,
                                                fontWeight = FontWeight.SemiBold,
                                                color = MaterialTheme.colorScheme.onSurface,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            Icon(
                                                CairnIcons.Right,
                                                null,
                                                Modifier.size(14.dp),
                                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                            )
                                        }
                                    }
                                }
                                if (pair.size == 1) Spacer(Modifier.weight(1f))
                            }
                        }
                    }
                },
            )
        }

        ChatPlanSettings(vm)

        SettingsSection("Stockage et cycle de vie") {
            TaskStorageSettings(vm)
            Spacer(Modifier.height(10.dp))
            ConversationRetentionSettings(vm)
        }

        SettingsSection("Serveur") {
            settings?.let { info ->
                Panel {
                    Text(
                        state.installation?.name ?: "Serveur",
                        style = MaterialTheme.typography.titleLarge,
                    )
                    Code(info.publicUrl)
                    ServerFactRow("Version serveur", info.version)
                    ServerFactRow("Concurrence hôte", "${info.concurrency}")
                    ServerFactRow("Application Android", BuildConfig.VERSION_NAME)
                    Code("Commit : ${info.commit}")
                    Text("Répertoire du worker", style = MaterialTheme.typography.labelLarge)
                    Code(info.home)
                    Text("Racines des projets", style = MaterialTheme.typography.labelLarge)
                    info.workspaceRoots.forEach { Code(it) }
                }
            } ?: LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    }
}

@Composable
private fun ServerFactRow(label: String, value: String) {
    Row(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            label,
            modifier = Modifier.weight(1f),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = FontWeight.SemiBold,
            color = MaterialTheme.colorScheme.onSurface,
        )
    }
}

/** Owner access, assistant OAuth connection, personal tokens and audit log. */
@Composable
fun AccessSettingsScreen(vm: CairnViewModel, state: Workspace, navigate: (String) -> Unit = {}) {
    if (!state.isOwner) return
    var settings by remember { mutableStateOf<InstallationSettings?>(null) }
    var grants by remember { mutableStateOf<List<Grant>>(emptyList()) }
    var audit by remember { mutableStateOf<List<AuditEntry>>(emptyList()) }
    var creating by rememberSaveable { mutableStateOf(false) }
    var revoke by rememberSaveable { mutableStateOf<String?>(null) }

    suspend fun load() {
        settings = vm.api.getInstallationSettings(GetInstallationSettingsInput())
        grants = vm.api.get("/tokens")
        audit = vm.api.listAudit(ListAuditInput()).entries
    }

    Poll("settings-access", 30_000) {
        try {
            load()
        } catch (e: Exception) {
            vm.report(e)
        }
    }

    Page {
        Heading("Accès et assistants", "Autorisations OAuth, jetons d’accès et audit.")

        SettingsSection("Autorisation") {
            SettingsRow(
                title = "Autoriser un assistant",
                subtitle = "Approuver une demande de connexion OAuth",
                icon = CairnIcons.Shield,
                tone = SettingsTone.WARNING,
                position = SettingsRowPosition.SINGLE,
                onClick = { navigate("authorize") },
            )
        }

        settings?.let { info ->
            Panel {
                Text("Connecter un assistant", style = MaterialTheme.typography.titleLarge)
                Text(
                    "Ajoutez cette adresse comme serveur MCP dans votre assistant, puis choisissez l’authentification OAuth."
                )
                val mcpUrl = state.origin.trimEnd('/') + "/mcp"
                Code(mcpUrl)
                CopyButton("Copier l’adresse MCP", mcpUrl)
                Text("Protocole : ${info.protocol}")
            }
            Panel {
                Text("Clients et jetons d’accès", style = MaterialTheme.typography.titleLarge)
                Button(
                    onClick = {
                        vm.clearMessage()
                        creating = true
                    }
                ) {
                    Text("Créer un jeton")
                }
                if (grants.isEmpty()) Text("Aucun accès accordé.")
                grants.forEach { grant ->
                    Text(grant.label, style = MaterialTheme.typography.titleMedium)
                    Text(
                        grant.scopes.joinToString(" · ") +
                            if (grant.clientId == "personal") " · Personnel" else " · OAuth"
                    )
                    TextButton(
                        onClick = {
                            vm.clearMessage()
                            revoke = grant.id
                        },
                        enabled = !state.busy,
                    ) {
                        Text("Révoquer")
                    }
                    HorizontalDivider()
                }
            }
        } ?: LinearProgressIndicator(Modifier.fillMaxWidth())

        Text("Journal d’audit", style = MaterialTheme.typography.titleLarge)
        OutlinedButton(onClick = { vm.perform { load() } }, enabled = !state.busy) {
            Text("Actualiser")
        }
        if (audit.isEmpty()) Text("Aucun événement.")
        audit.forEach { entry ->
            Panel {
                Text(entry.action, style = MaterialTheme.typography.titleMedium)
                Text(date(entry.createdAt), style = MaterialTheme.typography.labelMedium)
                Code(entry.detail)
            }
        }
    }

    if (creating) TokenEditor(vm, state, close = { creating = false }) { load() }
    revoke?.let { id ->
        Confirm(
            "Révoquer cet accès ?",
            "Ce client ne pourra plus utiliser ce jeton pour accéder à votre espace.",
            state.busy,
            state.error,
            { revoke = null },
        ) {
            vm.perform {
                api.request("DELETE", "/tokens/${segment(id)}")
                load()
                revoke = null
            }
        }
    }
}

/** Device-local app updates and performance diagnostics, available to owners and members. */
@Composable
fun AppDiagnosticsScreen(vm: CairnViewModel) {
    Page {
        Heading("Mises à jour et diagnostic", "Version installée et mesures sur cet appareil.")
        AppUpdateSettings()
        PerformanceSettings(vm)
    }
}

@Composable
internal fun AppearanceSettings(vm: CairnViewModel) {
    val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
    Panel {
        Text("Apparence", style = MaterialTheme.typography.titleLarge)
        Choice(
            "Thème",
            theme,
            listOf("system" to "Système", "light" to "Clair", "dark" to "Sombre"),
            vm::setTheme,
        )
    }
}

internal data class SettingsSearchEntry(
    val title: String,
    val detail: String,
    val route: String,
    val icon: ImageVector,
    val tone: SettingsTone,
    val ownerOnly: Boolean = false,
    val keywords: String = "",
)

private val AllSettingsSearchEntries =
    listOf(
        SettingsSearchEntry(
            title = "Agents",
            detail = "Espace de travail · Liste et édition des agents",
            route = "agents",
            icon = CairnIcons.Spark,
            tone = SettingsTone.PRIMARY,
            keywords = "ia assistant modele",
        ),
        SettingsSearchEntry(
            title = "Projets",
            detail = "Espace de travail · Dépôts autorisés",
            route = "projects",
            icon = CairnIcons.Folder,
            tone = SettingsTone.PRIMARY,
            keywords = "git github repo",
        ),
        SettingsSearchEntry(
            title = "Skills",
            detail = "Espace de travail · Compétences partagées",
            route = "skills",
            icon = CairnIcons.Book,
            tone = SettingsTone.PRIMARY,
            keywords = "competences instructions",
        ),
        SettingsSearchEntry(
            title = "Connexions IA",
            detail = "Intégrations · Codex, Claude Code, OpenCode, Antigravity",
            route = "connections",
            icon = CairnIcons.Bolt,
            tone = SettingsTone.SUCCESS,
            ownerOnly = true,
            keywords = "quota comptes fournisseurs claude codex opencode antigravity",
        ),
        SettingsSearchEntry(
            title = "Plugins",
            detail = "Intégrations · Discord, GitHub, Gmail, 1Password",
            route = "plugins",
            icon = CairnIcons.Layers,
            tone = SettingsTone.SUCCESS,
            ownerOnly = true,
            keywords = "discord github gmail 1password",
        ),
        SettingsSearchEntry(
            title = "Serveurs MCP",
            detail = "Intégrations · Outils et connexions MCP",
            route = "mcps",
            icon = CairnIcons.Hub,
            tone = SettingsTone.SUCCESS,
            ownerOnly = true,
            keywords = "oauth outils serveurs",
        ),
        SettingsSearchEntry(
            title = "Nœuds",
            detail = "Infrastructure · Machines d’exécution",
            route = "nodes",
            icon = CairnIcons.Server,
            tone = SettingsTone.SUCCESS,
            ownerOnly = true,
            keywords = "machines serveurs natif vm",
        ),
        SettingsSearchEntry(
            title = "Configuration de l’installation",
            detail = "Installation · Agents par défaut, Mode Plan, stockage, nettoyage",
            route = "settings",
            icon = CairnIcons.Tune,
            tone = SettingsTone.WARNING,
            ownerOnly = true,
            keywords = "plan stockage disque nettoyage retention serveur concurrence",
        ),
        SettingsSearchEntry(
            title = "Mode Plan dans le chat",
            detail = "Installation › Configuration",
            route = "settings",
            icon = CairnIcons.Tune,
            tone = SettingsTone.WARNING,
            ownerOnly = true,
            keywords = "plan composeur",
        ),
        SettingsSearchEntry(
            title = "Stockage par tâche",
            detail = "Installation › Configuration · Limite disque",
            route = "settings",
            icon = CairnIcons.Tune,
            tone = SettingsTone.WARNING,
            ownerOnly = true,
            keywords = "disque gio limite espace",
        ),
        SettingsSearchEntry(
            title = "Nettoyage automatique",
            detail = "Installation › Configuration · Expiration des environnements",
            route = "settings",
            icon = CairnIcons.Tune,
            tone = SettingsTone.WARNING,
            ownerOnly = true,
            keywords = "inactivite reserve expiration",
        ),
        SettingsSearchEntry(
            title = "Accès et assistants",
            detail = "Installation · OAuth, URL MCP, jetons personnels, audit",
            route = "settings/access",
            icon = CairnIcons.Shield,
            tone = SettingsTone.WARNING,
            ownerOnly = true,
            keywords = "jeton token oauth client audit mcp",
        ),
        SettingsSearchEntry(
            title = "Autoriser un assistant",
            detail = "Installation › Accès et assistants",
            route = "authorize",
            icon = CairnIcons.Shield,
            tone = SettingsTone.WARNING,
            ownerOnly = true,
            keywords = "consentement oauth lien",
        ),
        SettingsSearchEntry(
            title = "Journal des exécutions",
            detail = "Activité · Historique des tours",
            route = "runs",
            icon = CairnIcons.History,
            tone = SettingsTone.ANSWER,
            keywords = "runs historique taches",
        ),
        SettingsSearchEntry(
            title = "Compte Cairn",
            detail = "Compte · E-mail, passkeys, Google, GitHub",
            route = "settings/account",
            icon = CairnIcons.Key,
            tone = SettingsTone.PRIMARY,
            keywords = "email passkey google github connexion securite",
        ),
        SettingsSearchEntry(
            title = "Notifications",
            detail = "Cet appareil · Notifications push",
            route = "settings/notifications",
            icon = CairnIcons.Bell,
            tone = SettingsTone.NEUTRAL,
            keywords = "push alertes android",
        ),
        SettingsSearchEntry(
            title = "Apparence",
            detail = "Cet appareil · Thème système, clair ou sombre",
            route = "settings/appearance",
            icon = CairnIcons.Contrast,
            tone = SettingsTone.NEUTRAL,
            keywords = "theme clair sombre dark light systeme",
        ),
        SettingsSearchEntry(
            title = "Mises à jour et diagnostic",
            detail = "Cet appareil · Version APK et performances",
            route = "settings/app",
            icon = CairnIcons.DeviceUpdate,
            tone = SettingsTone.NEUTRAL,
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

internal fun filterSettingsSearch(query: String, isOwner: Boolean): List<SettingsSearchEntry> {
    val allowed = AllSettingsSearchEntries.filter { isOwner || !it.ownerOnly }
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
    val results = remember(query, state.isOwner) { filterSettingsSearch(query, state.isOwner) }

    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }

    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            IconButton(onClick = back) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, "Retour")
            }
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
                .padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (results.isEmpty()) {
                Empty(
                    title = "Aucun réglage trouvé",
                    text = "Essayez un autre mot-clé (ex. thème, stockage, notifications).",
                )
            } else {
                SettingsSection(if (query.isBlank()) "Accès rapides" else "Résultats") {
                    results.forEachIndexed { index, entry ->
                        val position =
                            when {
                                results.size == 1 -> SettingsRowPosition.SINGLE
                                index == 0 -> SettingsRowPosition.FIRST
                                index == results.lastIndex -> SettingsRowPosition.LAST
                                else -> SettingsRowPosition.MIDDLE
                            }
                        SettingsRow(
                            title = entry.title,
                            subtitle = entry.detail,
                            icon = entry.icon,
                            tone = entry.tone,
                            position = position,
                            onClick = {
                                if (entry.route == "settings/appearance") {
                                    showAppearance = true
                                } else {
                                    open(entry.route)
                                }
                            },
                        )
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

@Composable
private fun TokenEditor(
    vm: CairnViewModel,
    state: Workspace,
    close: () -> Unit,
    refresh: suspend () -> Unit,
) {
    var label by rememberSaveable { mutableStateOf("") }
    var scopes by rememberSaveable { mutableStateOf(listOf("read")) }
    // Displayed once, never stored in SavedState, files, or a ViewModel.
    var token by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = { if (!state.busy) close() },
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text(if (token.isEmpty()) "Créer un jeton" else "Votre nouveau jeton") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (token.isEmpty()) {
                    Field("Nom du client", label, { label = it })
                    listOf(
                            "read" to "Lire",
                            "run" to "Lancer et arrêter des tâches",
                            "manage" to "Gérer les ressources",
                        )
                        .forEach { (scope, title) ->
                            Toggle(title, scope in scopes) { checked ->
                                scopes = if (checked) scopes + scope else scopes - scope
                            }
                        }
                } else {
                    Text("Copiez ce jeton maintenant. Il ne sera plus affiché après fermeture.")
                    Code(token)
                    CopyButton("Copier le jeton", token, sensitive = true)
                }
                ConnectionFeedbackNotice()
                state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            if (token.isEmpty())
                TextButton(
                    onClick = {
                        vm.perform {
                            token =
                                api.send<TokenResult>(
                                        "POST",
                                        "/tokens",
                                        buildJsonObject {
                                            put("label", label)
                                            put("scopes", wireJson.encodeToJsonElement(scopes))
                                        },
                                    )
                                    .token
                            refresh()
                        }
                    },
                    enabled =
                        label.isNotBlank() &&
                            label.length <= 100 &&
                            scopes.isNotEmpty() &&
                            !state.busy,
                ) {
                    Text("Créer")
                }
            else TextButton(onClick = close) { Text("Terminé") }
        },
        dismissButton = {
            if (token.isEmpty())
                TextButton(onClick = close, enabled = !state.busy) { Text("Annuler") }
        },
    )
}
