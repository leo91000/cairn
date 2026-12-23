package build.cairn.app.ui

import android.Manifest
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.BuildConfig
import build.cairn.app.data.*
import build.cairn.contracts.GetInstallationSettingsInput
import build.cairn.contracts.InstallationSettings
import build.cairn.contracts.getInstallationSettings

/**
 * The account, the installation and this device. Everyone reaches it; what belongs to the
 * installation shows for its owner.
 */
@Composable
internal fun SettingsScreen(
    vm: CairnViewModel,
    state: Workspace,
    back: () -> Unit,
    navigate: (String) -> Unit,
) {
    var signingOut by rememberSaveable { mutableStateOf(false) }
    var showConnection by rememberSaveable { mutableStateOf(false) }
    SignalPage(
        "Réglages",
        back,
        Modifier.testTag("settings-home"),
        action = {
            RoundAction("Rechercher dans les réglages", CairnIcons.Search) {
                navigate("settings/search")
            }
        },
    ) {
        AccountRows(
            state,
            openAccount = { navigate("settings/account") },
            openConnection = { showConnection = true },
        )

        SignalSection("Cet appareil")
        NotificationRow(vm, state.busy) { navigate("settings/notifications") }
        RowDivider()
        AppearanceRow(vm)
        RowDivider()
        SettingLink(
            "Mises à jour et diagnostic",
            "Version ${BuildConfig.VERSION_NAME}",
            CairnIcons.DeviceUpdate,
        ) {
            navigate("settings/app")
        }

        if (state.isOwner) InstallationRows(state, navigate)

        SignOutRow(state.busy) {
            if (state.isOwner) {
                vm.clearMessage()
                signingOut = true
            } else vm.perform { logout() }
        }
    }

    if (showConnection) ConnectionSheet(vm, state, close = { showConnection = false })
    if (signingOut)
        Confirm(
            "Se déconnecter ?",
            "Les tâches continueront sur le serveur.",
            state.busy,
            state.error,
            { signingOut = false },
        ) {
            vm.perform { logout() }
        }
}

@Composable
private fun SettingLink(title: String, subtitle: String, icon: ImageVector, open: () -> Unit) =
    SignalRow(title, subtitle, leading = { RowMark(icon) }, onClick = open)

@Composable
private fun AccountRows(
    state: Workspace,
    openAccount: () -> Unit,
    openConnection: () -> Unit,
) {
    val email = state.session.account?.email.orEmpty()
    SignalRow(
        "Compte Cairn",
        email,
        leading = {
            Box(
                Modifier.size(40.dp)
                    .background(MaterialTheme.colorScheme.primaryContainer, CircleShape)
                    .clearAndSetSemantics {},
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    initial(email.substringBefore('@')),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                    color = MaterialTheme.colorScheme.onPrimaryContainer,
                )
            }
        },
        onClick = openAccount,
    )
    val installation = state.installation ?: return
    val route = connectionRoute(installation, state.transportRoute)
    val several = state.session.installations.size > 1
    RowDivider()
    SignalRow(
        installation.name,
        "${installation.role.label} · ${route.summary}",
        Modifier.testTag("settings-installation-switcher"),
        leading = { RowMark(CairnIcons.Home) },
        trailing =
            if (several) {
                { RowEnd("Changer") }
            } else null,
        onClick = openConnection,
    )
}

@Composable
private fun NotificationRow(vm: CairnViewModel, busy: Boolean, open: () -> Unit) {
    val context = LocalContext.current
    val enabled by vm.notifications.enabled.collectAsStateWithLifecycle(false)
    val reenroll by vm.notifications.nativeReenrollmentRequired.collectAsStateWithLifecycle(false)
    var allowed by remember { mutableStateOf(notificationsAllowed(context)) }
    Poll("settings-notification-permission", 3000) { allowed = notificationsAllowed(context) }
    val permission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            allowed = granted && notificationsAllowed(context)
            if (allowed) vm.perform { setNativeNotifications(true) } else open()
        }
    SignalRow(
        "Notifications",
        when {
            reenroll -> "Réactivation requise"
            !allowed -> "Désactivées dans Android"
            enabled -> "Quand un agent vous attend"
            else -> "Désactivées sur cet appareil"
        },
        leading = { RowMark(CairnIcons.Bell) },
        subtitleColor =
            if (reenroll) signal.attention else MaterialTheme.colorScheme.onSurfaceVariant,
        trailing = {
            Switch(
                checked = enabled,
                enabled = !busy,
                onCheckedChange = { next ->
                    if (!next || allowed) vm.perform { setNativeNotifications(next) }
                    else if (Build.VERSION.SDK_INT >= 33)
                        permission.launch(Manifest.permission.POST_NOTIFICATIONS)
                    else open()
                },
                modifier = Modifier.semantics { contentDescription = "Notifications push" },
            )
        },
        onClick = open,
    )
}

/** What the theme's choices take, then what surrounds its name in the row. */
private val AppearanceChoices = 216.dp
private val AppearanceRowEdges = 64.dp

/** The theme is chosen in place, under its name when both do not fit on a line. */
@Composable
private fun AppearanceRow(vm: CairnViewModel) {
    val theme by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
    val fontScale = LocalDensity.current.fontScale
    val choices: @Composable (Modifier) -> Unit = { modifier ->
        SignalTabs(
            listOf("system" to "Auto", "light" to "Clair", "dark" to "Sombre").map {
                SignalTab(it.first, it.second)
            },
            theme,
            modifier.testTag("appearance"),
            vm::setTheme,
        )
    }
    BoxWithConstraints {
        val name = 84.dp * fontScale
        val beside = fontScale <= 1.3f && maxWidth >= AppearanceRowEdges + name + AppearanceChoices
        Column {
            SignalRow(
                "Apparence",
                leading = { RowMark(CairnIcons.Contrast) },
                trailing =
                    if (beside) {
                        { choices(Modifier.width(AppearanceChoices)) }
                    } else null,
            )
            if (!beside) choices(Modifier.padding(bottom = 12.dp))
        }
    }
}

@Composable
private fun InstallationRows(state: Workspace, navigate: (String) -> Unit) {
    SignalSection("Installation")
    SettingLink(
        "Agents de code",
        "Valeurs par défaut et Mode Plan",
        CairnIcons.Code,
    ) {
        navigate("settings/coding-agents")
    }
    RowDivider()
    SettingLink(
        "Stockage et nettoyage",
        "Limite par tâche, environnements inactifs",
        CairnIcons.Hourglass,
    ) {
        navigate("settings/storage")
    }
    if (hasWebAddress(state)) {
        RowDivider()
        SettingLink(
            "Adresse web",
            "Sous-domaine de l’installation",
            CairnIcons.External,
        ) {
            navigate("settings/address")
        }
    }
    RowDivider()
    SettingLink("Serveur", "Version, adresse et dossiers", CairnIcons.Server) {
        navigate("settings/server")
    }

    SignalSection("Accès")
    SettingLink(
        "Assistants et jetons",
        "Autoriser un assistant, créer un jeton",
        CairnIcons.Key,
    ) {
        navigate("settings/access")
    }
    RowDivider()
    SettingLink("Journal d’audit", "Ce qui a été fait, et quand", CairnIcons.Log) {
        navigate("settings/audit")
    }
}

@Composable
private fun SignOutRow(busy: Boolean, signOut: () -> Unit) {
    Row(
        Modifier.padding(top = 20.dp)
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .clickable(enabled = !busy, role = Role.Button, onClick = signOut)
            .heightIn(min = 56.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(Modifier.size(40.dp), contentAlignment = Alignment.Center) {
            Icon(CairnIcons.Logout, null, Modifier.size(20.dp), tint = signal.attention)
        }
        Text(
            "Se déconnecter",
            style = MaterialTheme.typography.titleSmall,
            color = signal.attention,
        )
    }
}

/** The defaults every agent starts from, and whether conversations offer Plan. */
@Composable
internal fun CodingAgentSettingsScreen(
    vm: CairnViewModel,
    back: () -> Unit,
    navigate: (String) -> Unit,
) {
    SignalPage("Agents de code", back, subtitle = "Pour toute l’installation") {
        Note("Valeurs de départ. Chaque agent peut avoir les siennes.")
        codingAgents.forEachIndexed { index, agent ->
            if (index > 0) RowDivider()
            SignalRow(
                providerLabel(agent.provider),
                leading = { ProviderBrand(agent.provider, 40.dp) },
            ) {
                navigate("coding-agent-configuration/${agent.provider}")
            }
        }
        SignalSection("Nouvelle conversation")
        ChatPlanSettings(vm)
    }
}

@Composable
internal fun StorageSettingsScreen(vm: CairnViewModel, back: () -> Unit) {
    SignalPage("Stockage et nettoyage", back, spacing = 16.dp) {
        TaskStorageSettings(vm)
        ConversationRetentionSettings(vm)
    }
}

@Composable
internal fun WebAddressScreen(vm: CairnViewModel, state: Workspace, back: () -> Unit) {
    SignalPage("Adresse web", back, subtitle = state.installation?.name.orEmpty()) {
        InstallationSubdomain(state, vm::setInstallationSubdomain)
    }
}

@Composable
internal fun ServerScreen(vm: CairnViewModel, state: Workspace, back: () -> Unit) {
    var settings by remember { mutableStateOf<InstallationSettings?>(null) }
    Poll("settings-server", 30_000) {
        try {
            settings = vm.api.getInstallationSettings(GetInstallationSettingsInput())
        } catch (e: Exception) {
            vm.report(e)
        }
    }
    SignalPage("Serveur", back, subtitle = state.installation?.name.orEmpty()) {
        val info = settings
        if (info == null) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
            return@SignalPage
        }
        Panel {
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

/** Device-local app updates and performance diagnostics, available to owners and members. */
@Composable
internal fun AppDiagnosticsScreen(vm: CairnViewModel, back: () -> Unit) {
    SignalPage(
        "Mises à jour et diagnostic",
        back,
        subtitle = "Cet appareil",
        spacing = 16.dp,
    ) {
        AppUpdateSettings()
        PerformanceSettings(vm)
    }
}
