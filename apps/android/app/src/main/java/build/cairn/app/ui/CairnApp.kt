@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
)

package build.cairn.app.ui

import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavController
import androidx.navigation.compose.*
import androidx.navigation.navArgument
import build.cairn.app.data.*
import build.cairn.app.diagnostics.PerfConnection
import build.cairn.app.diagnostics.PerfScreen
import build.cairn.app.diagnostics.Performance
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Top-level destinations reached from the dock; everything else is a pushed screen. */
private val topLevel = setOf("fil", "rules", "atelier")
private const val NEW_CHAT_FOCUS_REQUEST = "new-chat-focus-request"

/** Screens that take the whole height: no dock, no generic top bar. */
private fun focusedRoute(route: String) =
    route.startsWith("chat/") ||
        route.startsWith("new-chat") ||
        route.startsWith("run/") ||
        route.startsWith("agents/") ||
        route.startsWith("mcps/") ||
        route.startsWith("coding-agent-configuration/") ||
        route == "search" ||
        route == "settings/search" ||
        route.startsWith("rules/edit/")

internal fun dockSelection(route: String): String {
    val page = route.substringBefore('?')
    return when {
        page in topLevel -> page
        page.startsWith("chat/") || page.startsWith("new-chat") || page == "search" -> "fil"
        else -> "atelier"
    }
}

@Composable
fun CairnApp(
    sharedUrl: String = "",
    consumedShare: () -> Unit = {},
    vm: CairnViewModel = viewModel(),
    targetChat: String = "",
    targetCacheScope: String = "",
    consumedTarget: () -> Unit = {},
    credentials: CairnCredentials? = null,
    targetAccount: String = "",
) {
    val state by vm.state.collectAsStateWithLifecycle()
    CompositionLocalProvider(
        LocalCairnCredentials provides credentials,
        LocalConnectionFeedback provides ConnectionFeedback(state.connectionLost, state.notice),
    ) {
        // Gives every screen, including those outside the workspace Scaffold, the theme's
        // background and content colors instead of black text on the window background.
        Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            CairnAppContent(
                state,
                sharedUrl,
                consumedShare,
                vm,
                targetChat,
                targetCacheScope,
                consumedTarget,
                targetAccount,
            )
        }
    }
}

@Composable
private fun CairnAppContent(
    state: Workspace,
    sharedUrl: String,
    consumedShare: () -> Unit,
    vm: CairnViewModel,
    targetChat: String,
    targetCacheScope: String,
    consumedTarget: () -> Unit,
    targetAccount: String,
) {
    PerformanceUpload(vm, state)
    SideEffect {
        Performance.connection =
            when {
                !state.session.authenticated || state.installation == null -> PerfConnection.NONE
                state.installation?.online != true -> PerfConnection.OFFLINE
                state.transportRoute == "direct" -> PerfConnection.DIRECT
                else -> PerfConnection.RELAY
            }
        if (!state.session.authenticated) Performance.screen = PerfScreen.STARTUP
    }
    val pushReenrollmentRequired by
        vm.notifications.nativeReenrollmentRequired.collectAsStateWithLifecycle(false)
    // The owner may give or remove access to agents at any time: a member's app follows within a
    // short delay while it is shown, and at once when it comes back.
    val lifecycleScope = rememberCoroutineScope()
    LifecycleStartEffect(state.installation?.id) {
        val refreshing = lifecycleScope.launch {
            while (true) {
                vm.refreshUsableAgents()
                delay(30_000)
            }
        }
        onStopOrDispose { refreshing.cancel() }
    }
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(state.notice) {
        state.notice?.let {
            snackbar.showSnackbar(it)
            vm.clearNotice()
        }
    }
    if (!state.ready) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            CircularProgressIndicator()
        }
        return
    }
    // Pages outside the workspace Scaffold each apply the system bar insets once themselves.
    if (state.restoringSession) {
        AuthBackdrop {
            Box(
                Modifier.fillMaxSize().systemBarsPadding().padding(20.dp),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    Modifier.widthIn(max = 440.dp).fillMaxWidth(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(20.dp),
                ) {
                    Wordmark()
                    AuthCard {
                        Heading(
                            "Connexion à Beacon",
                            "Votre session est conservée sur cet appareil.",
                        )
                        if (!state.error.isNullOrBlank()) {
                            ErrorNotice(state.error, vm::clearMessage)
                        }
                        if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                        Button(
                            onClick = { vm.perform { retrySession() } },
                            enabled = !state.busy,
                            shape = androidx.compose.foundation.shape.RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        ) {
                            Text("Réessayer")
                        }
                    }
                }
            }
        }
        return
    }
    if (!state.session.authenticated) {
        LoginScreen(vm, state)
        return
    }
    var authorizationUrl by rememberSaveable(state.session.account?.id) { mutableStateOf("") }
    var shareRevision by rememberSaveable(state.session.account?.id) { mutableIntStateOf(0) }
    val sharedConsent: McpConsentState = viewModel(key = "shared-mcp-consent")
    // A share waits for an in-flight decision and for this account's open summary, which holds
    // the client's single-use return link, so a new request never discards an approval. A summary
    // whose dialog was dropped (sign-out, account switch) no longer holds anything.
    val showingSummary =
        authorizationUrl.isNotBlank() &&
            sharedConsent.completed?.let { it.accountId == state.session.account?.id } == true
    LaunchedEffect(sharedUrl, state.busy, showingSummary) {
        if (sharedUrl.isNotBlank() && !state.busy && !showingSummary) {
            sharedConsent.completed = null
            authorizationUrl = sharedUrl
            shareRevision++
            consumedShare()
        }
    }
    if (authorizationUrl.isNotBlank()) {
        val dismissAuthorization = {
            if (!state.busy) {
                sharedConsent.completed = null
                authorizationUrl = ""
            }
        }
        Dialog(
            onDismissRequest = dismissAuthorization,
            properties =
                DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
        ) {
            Surface(Modifier.fillMaxSize()) {
                Box(Modifier.fillMaxSize().systemBarsPadding().imePadding()) {
                    key(state.session.account?.id, shareRevision) {
                        AuthorizeScreen(
                            vm,
                            state,
                            authorizationUrl,
                            sharedConsent,
                            dismissAuthorization,
                            pendingShare = sharedUrl.isNotBlank(),
                        )
                    }
                    SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter))
                }
            }
        }
    }
    var approvedTarget by
        remember(targetChat, targetCacheScope, targetAccount) { mutableStateOf(false) }
    LaunchedEffect(targetChat, targetCacheScope, targetAccount, state.session.account?.id) {
        if (targetChat.isNotBlank()) {
            try {
                approvedTarget = vm.openNotification(targetCacheScope, targetAccount)
                if (!approvedTarget) {
                    vm.notify(
                        "Cette notification ne correspond plus à une installation accessible."
                    )
                    consumedTarget()
                }
            } catch (error: Exception) {
                vm.report(error)
                consumedTarget()
            }
        }
    }
    Poll(state.session.account?.id, 30_000) {
        if (!state.busy) {
            try {
                vm.refreshInstallations()
            } catch (e: Exception) {
                vm.report(e)
            }
        }
    }

    if (state.installation == null) {
        val context = LocalContext.current
        Box(Modifier.fillMaxSize().systemBarsPadding()) {
            Page {
                Heading(
                    "Aucune installation",
                    "Ajoutez ou revendiquez une installation depuis Beacon.",
                )
                Text(state.session.account?.email.orEmpty())
                Text("Les installations de votre compte Cairn apparaîtront ici.")
                Text(
                    "Obtenez la commande d’installation dans Beacon, ou associez une installation existante avec cairn claim."
                )
                Button(onClick = { browse(context, state.origin.trimEnd('/') + "/claim") }) {
                    Text("Ajouter une installation")
                }
                TextButton(onClick = { vm.perform { refreshInstallations() } }) {
                    Text("Actualiser")
                }
                AccountSettings(vm, state)
                NotificationSettings(vm)
                PerformanceSettings(vm)
                TextButton(onClick = { vm.perform { logout() } }) { Text("Se déconnecter") }
                state.error?.let { ErrorNotice(it, vm::clearMessage) }
            }
            SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter))
        }
        return
    }
    val installation = checkNotNull(state.installation)
    // No installation row above the workspace: each screen's own header shows it, and only the
    // workspace Scaffold (or the offline page below) applies the system bar insets.
    key(installation.id, installation.role, state.session.csrf) {
        if (!installation.online || installation.updateRequired || state.protocolError != null) {
            var connection by rememberSaveable { mutableStateOf(false) }
            Box(Modifier.fillMaxSize().systemBarsPadding()) {
                Page {
                    if (pushReenrollmentRequired) PushReenrollmentNotice()
                    InstallationHeader(state, openConnection = { connection = true })
                    ConnectionLostNotice(state.connectionLost)
                    Heading(
                        if (installation.updateRequired || state.protocolError != null)
                            "Mise à jour requise"
                        else "Installation hors ligne",
                        state.protocolError
                            ?: if (installation.updateRequired)
                                "Mettez à jour l’installation avant de l’utiliser avec cette app."
                            else
                                "Les exécutions continuent sur votre installation. Réessayez lorsqu’elle sera connectée.",
                    )
                    TextButton(onClick = { vm.perform { refreshInstallations() } }) {
                        Text("Actualiser")
                    }
                    InstallationSubdomain(state, vm::setInstallationSubdomain)
                    PerformanceSettings(vm)
                    TextButton(onClick = { vm.perform { logout() } }) { Text("Se déconnecter") }
                    state.error?.let { ErrorNotice(it, vm::clearMessage) }
                }
                SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter))
            }
            if (connection) ConnectionSheet(vm, state, close = { connection = false })
        } else
            WorkspaceApp(
                vm,
                state,
                snackbar,
                if (approvedTarget) targetChat else "",
                targetCacheScope,
                consumedTarget,
                pushReenrollmentRequired,
            )
    }
}

@Composable
private fun PushReenrollmentNotice() {
    Text(
        NATIVE_PUSH_REENROLLMENT_MESSAGE,
        modifier = Modifier.padding(12.dp),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.error,
    )
}

@Composable
private fun WorkspaceApp(
    vm: CairnViewModel,
    state: Workspace,
    snackbar: SnackbarHostState,
    targetChat: String,
    targetCacheScope: String,
    consumedTarget: () -> Unit,
    pushReenrollmentRequired: Boolean,
) {
    val nav = rememberNavController()
    val browserHost = rememberInMemory("mcp-browser-host") { McpBrowserHost() }.value
    val browserContext = LocalContext.current
    DisposableEffect(nav, browserHost, browserContext) {
        val listener = NavController.OnDestinationChangedListener { controller, _, _ ->
            controller.currentBackStackEntry?.let { browserHost.show(it.id, browserContext) }
        }
        nav.addOnDestinationChangedListener(listener)
        onDispose {
            nav.removeOnDestinationChangedListener(listener)
            browserHost.detach(browserContext)
        }
    }
    fun openConnections() {
        if (state.isOwner) nav.navigate("connections")
        else vm.notify("Demandez au propriétaire de reconnecter le compte.")
    }

    fun openSettings() = nav.navigate("settings") { launchSingleTop = true }

    val backStack by nav.currentBackStackEntryAsState()
    val route = backStack?.destination?.route ?: "fil"
    var detailScreen by remember(route) { mutableStateOf<PerfScreen?>(null) }
    val performanceScreen = detailScreen ?: PerfScreen.fromRoute(route)
    SideEffect { Performance.screen = performanceScreen }
    LaunchedEffect(targetChat, vm.api.cacheScope) {
        if (targetChat.isNotBlank() && targetCacheScope == vm.api.cacheScope) {
            nav.navigate(notificationRoute(targetChat)) {
                // A pager may now display a different page from its route's starting id.
                val pager = nav.currentDestination?.route
                if (pager == "chat/{id}" || pager == "fil/run/{id}") {
                    popUpTo(pager) { inclusive = true }
                }
                launchSingleTop = true
            }
            consumedTarget()
        }
    }
    var focusedContent by remember(route) { mutableStateOf(false) }
    val focused = focusedContent || focusedRoute(route)
    val selected = dockSelection(route)
    val conversations = rememberFilConversations(vm, state)
    val feed =
        buildFeed(
            conversations.state?.chats.orEmpty().filter { it.lifecycle == "active" },
            vm.localReads,
            usable = state.usableAgents,
        )
    val attention = filAttention(feed)
    fun navigate(target: String) {
        nav.navigate(target) {
            popUpTo("fil") { saveState = true }
            launchSingleTop = true
            restoreState = true
        }
    }
    fun create() {
        nav.navigate("new-chat") { launchSingleTop = true }
        val savedState = nav.currentBackStackEntry?.savedStateHandle ?: return
        savedState[NEW_CHAT_FOCUS_REQUEST] = (savedState.get<Int>(NEW_CHAT_FOCUS_REQUEST) ?: 0) + 1
    }
    CompositionLocalProvider(
        LocalFocusMode provides { focusedContent = it },
        LocalPerformanceScreen provides { detailScreen = it },
        LocalSnackbar provides snackbar,
        LocalAgentPortraits provides rememberAgentPortraits(vm, state),
        LocalFilSnapshot provides FilSnapshot(conversations),
    ) {
        BoxWithConstraints(
            Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)
        ) {
            val wide = maxWidth >= 700.dp
            Row {
                if (wide && !focusedContent)
                    NavigationRail(
                        Modifier.fillMaxHeight(),
                        containerColor = MaterialTheme.colorScheme.background,
                        header = {
                            Spacer(Modifier.height(16.dp))
                            RoundAction(
                                "Nouvelle conversation",
                                CairnIcons.Plus,
                                container = MaterialTheme.colorScheme.primary,
                                content = MaterialTheme.colorScheme.onPrimary,
                                outlined = false,
                                size = 52.dp,
                                onClick = ::create,
                            )
                            Spacer(Modifier.height(8.dp))
                        },
                    ) {
                        DockItems.forEach { d ->
                            NavigationRailItem(
                                selected == d.route,
                                { navigate(d.route) },
                                icon = {
                                    FilNavigationBadge(
                                        if (d.route == "fil") attention else FilAttention()
                                    ) {
                                        Icon(d.icon, d.label)
                                    }
                                },
                                label = { Text(d.label) },
                                colors =
                                    NavigationRailItemDefaults.colors(
                                        indicatorColor = MaterialTheme.colorScheme.primary,
                                        selectedIconColor = MaterialTheme.colorScheme.onPrimary,
                                        selectedTextColor = MaterialTheme.colorScheme.primary,
                                    ),
                            )
                        }
                    }
                Scaffold(
                    modifier = Modifier.weight(1f).imePadding(),
                    containerColor = MaterialTheme.colorScheme.background,
                    snackbarHost = { SnackbarHost(snackbar) },
                    topBar = {
                        if (!focused && route.substringBefore('?') !in topLevel)
                            TopAppBar(
                                title = {},
                                navigationIcon = {
                                    IconButton(onClick = { nav.popBackStack() }) {
                                        Icon(Icons.AutoMirrored.Filled.ArrowBack, "Retour")
                                    }
                                },
                                actions = {
                                    IconButton(
                                        onClick = { vm.perform { refresh() } },
                                        enabled = !state.busy,
                                    ) {
                                        Icon(Icons.Default.Refresh, "Actualiser l’espace")
                                    }
                                },
                                colors =
                                    TopAppBarDefaults.topAppBarColors(
                                        containerColor = MaterialTheme.colorScheme.background
                                    ),
                            )
                    },
                    bottomBar = {
                        if (!wide && !focused && !WindowInsets.isImeVisible)
                            CairnDock(
                                selected,
                                ::navigate,
                                ::create,
                                Modifier.navigationBarsPadding(),
                                attention,
                            )
                    },
                ) { padding ->
                    Column(Modifier.padding(padding)) {
                        if (pushReenrollmentRequired) PushReenrollmentNotice()
                        if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                        ConnectionLostNotice(state.connectionLost)
                        if (route != "authorize")
                            state.error?.let { ErrorNotice(it, vm::clearMessage) }
                        NavHost(
                            nav,
                            "fil",
                            Modifier.weight(1f),
                            // The default predictive back only scales the leaving screen, so its
                            // content stayed opaque while the screen below faded in.
                            predictivePopExitTransition = {
                                scaleOut(targetScale = 0.7f) + fadeOut(tween(700))
                            },
                        ) {
                            composable("fil") {
                                FilScreen(
                                    vm,
                                    state,
                                    openChat = { nav.navigate("chat/$it") },
                                    openConnections = ::openConnections,
                                    search = { nav.navigate("search") },
                                    openAccount = {
                                        nav.navigate("settings/account") { launchSingleTop = true }
                                    },
                                    openSettings = ::openSettings,
                                )
                            }
                            composable("search") {
                                SearchScreen(
                                    vm,
                                    state,
                                    back = { nav.popBackStack() },
                                    openChat = { nav.navigate("chat/$it") { popUpTo("fil") } },
                                    newChat = { agent ->
                                        nav.navigate("new-chat?agent=$agent&project=") {
                                            popUpTo("fil")
                                        }
                                    },
                                    open = { nav.navigate(it) { popUpTo("fil") } },
                                )
                            }
                            composable("chat/{id}") { entry ->
                                ChatScreen(
                                    vm,
                                    state,
                                    entry.arguments?.getString("id"),
                                    openChat = { nav.navigate("chat/$it") { popUpTo("fil") } },
                                    openRun = { nav.navigate("run/$it") },
                                    back = { nav.popBackStack() },
                                    create = { nav.navigate("new-chat") },
                                    openConnections = ::openConnections,
                                    openSettings = ::openSettings,
                                )
                            }
                            composable("new-chat?agent={agent}&project={project}") { entry ->
                                val composerFocusRequest by
                                    entry.savedStateHandle
                                        .getStateFlow(NEW_CHAT_FOCUS_REQUEST, 0)
                                        .collectAsStateWithLifecycle()
                                ChatScreen(
                                    vm,
                                    state,
                                    null,
                                    initialAgent =
                                        entry.arguments?.getString("agent")?.takeIf {
                                            canUseAgent(state.usableAgents, it)
                                        } ?: defaultAgent(state.usableAgents, state.agents),
                                    initialProject =
                                        entry.arguments?.getString("project").orEmpty(),
                                    composerFocusRequest = composerFocusRequest,
                                    openChat = { nav.navigate("chat/$it") { popUpTo("fil") } },
                                    openRun = { nav.navigate("run/$it") },
                                    back = { nav.popBackStack() },
                                    create = { nav.navigate("new-chat") },
                                    openConnections = ::openConnections,
                                    openSettings = ::openSettings,
                                )
                            }
                            composable(
                                "rules?agent={agent}&instance={instance}&rule={rule}",
                                arguments =
                                    listOf(
                                        navArgument("agent") { defaultValue = "" },
                                        navArgument("instance") { defaultValue = "" },
                                        navArgument("rule") { defaultValue = "" },
                                    ),
                            ) { entry ->
                                val agent = entry.arguments?.getString("agent").orEmpty()
                                val instance = entry.arguments?.getString("instance").orEmpty()
                                RulesScreen(
                                    vm,
                                    state,
                                    entry.arguments?.getString("rule").orEmpty(),
                                    agent,
                                    instance,
                                    openConversation = { nav.navigate("chat/${segment(it)}") },
                                ) { id ->
                                    nav.navigate(
                                        "rules/edit/${id.ifBlank { "new" }}?agent=${segment(agent)}&instance=${segment(instance)}"
                                    )
                                }
                            }
                            composable(
                                "rules/edit/{id}?agent={agent}&instance={instance}",
                                arguments =
                                    listOf(
                                        navArgument("agent") { defaultValue = "" },
                                        navArgument("instance") { defaultValue = "" },
                                    ),
                            ) { entry ->
                                val id =
                                    entry.arguments
                                        ?.getString("id")
                                        .orEmpty()
                                        .takeUnless { it == "new" }
                                        .orEmpty()
                                RuleEditorScreen(
                                    vm,
                                    state,
                                    id,
                                    entry.arguments?.getString("agent").orEmpty(),
                                    entry.arguments?.getString("instance").orEmpty(),
                                    saved = { saved ->
                                        nav.navigate("rules?rule=${segment(saved)}") {
                                            popUpTo(
                                                "rules/edit/{id}?agent={agent}&instance={instance}"
                                            ) {
                                                inclusive = true
                                            }
                                            launchSingleTop = true
                                        }
                                    },
                                    back = { nav.popBackStack() },
                                )
                            }
                            composable("runs") { RunsScreen(vm) { nav.navigate("run/$it") } }
                            composable("run/{id}") { entry ->
                                RunScreen(
                                    vm,
                                    state,
                                    entry.arguments?.getString("id").orEmpty(),
                                    openChat = { nav.navigate("chat/$it") },
                                    back = { nav.popBackStack() },
                                ) {
                                    nav.navigate("run/$it") {
                                        popUpTo("run/{id}") { inclusive = true }
                                    }
                                }
                            }
                            composable("atelier") {
                                AtelierScreen(vm, state) { nav.navigate(it) }
                            }
                            composable("agents") {
                                ResourcesScreen(
                                    vm,
                                    state,
                                    true,
                                    openAgent = { nav.navigate("agents/${segment(it)}") },
                                ) { agent, project ->
                                    nav.navigate("new-chat?agent=$agent&project=$project")
                                }
                            }
                            if (state.isOwner)
                                composable(
                                    "agents/{id}?section={section}",
                                    arguments =
                                        listOf(navArgument("section") { defaultValue = "" }),
                                ) { entry ->
                                    val id = entry.arguments?.getString("id").orEmpty()
                                    AgentScreen(
                                        vm,
                                        state,
                                        if (id == "new") "" else id,
                                        back = { nav.popBackStack() },
                                        chat = { nav.navigate("new-chat?agent=$it&project=") },
                                        navigate = { nav.navigate(it) },
                                        initialSection =
                                            entry.arguments?.getString("section").orEmpty(),
                                    )
                                }
                            composable("projects") {
                                ResourcesScreen(vm, state, false) { agent, project ->
                                    nav.navigate("new-chat?agent=$agent&project=$project")
                                }
                            }
                            if (state.isOwner)
                                composable("mcps") { entry ->
                                    CompositionLocalProvider(
                                        LocalMcpBrowserTarget provides
                                            {
                                                browserHost.capture(entry.id)
                                            }
                                    ) {
                                        McpsScreen(vm, state) { nav.navigate(it) }
                                    }
                                }
                            if (state.isOwner)
                                composable(
                                    "mcps/{id}?section={section}&oauth={oauth}",
                                    arguments =
                                        listOf(
                                            navArgument("section") { defaultValue = "" },
                                            navArgument("oauth") { defaultValue = "" },
                                        ),
                                ) { entry ->
                                    CompositionLocalProvider(
                                        LocalMcpBrowserTarget provides
                                            {
                                                browserHost.capture(entry.id)
                                            }
                                    ) {
                                        McpScreen(
                                            vm,
                                            state,
                                            entry.arguments?.getString("id").orEmpty(),
                                            initialSection =
                                                entry.arguments?.getString("section").orEmpty(),
                                            signingIn =
                                                entry.arguments
                                                    ?.getString("oauth")
                                                    .orEmpty()
                                                    .isNotEmpty(),
                                            back = { nav.popBackStack() },
                                            navigate = { nav.navigate(it) },
                                        )
                                    }
                                }
                            composable("skills") { SkillsScreen(vm, state) }
                            if (state.isOwner)
                                composable("connections") {
                                    ConnectionsScreen(vm, state) { nav.navigate("run/$it") }
                                }
                            if (state.isOwner)
                                composable("plugins") {
                                    PluginsScreen(vm, state) {
                                        nav.navigate("plugins/${segment(it)}")
                                    }
                                }
                            if (state.isOwner)
                                composable("plugins/{id}") { entry ->
                                    PluginScreen(
                                        vm,
                                        state,
                                        entry.arguments?.getString("id").orEmpty(),
                                        openChat = { nav.navigate("chat/$it") },
                                        openAgents = { nav.navigate("agents") },
                                        openRules = {
                                            nav.navigate("rules?instance=${segment(it)}")
                                        },
                                    )
                                }
                            if (state.isOwner)
                                composable("nodes") {
                                    NodesScreen(
                                        vm,
                                        state,
                                        openRun = { nav.navigate("run/$it") },
                                        openAgents = { nav.navigate("agents") },
                                    )
                                }
                            composable("settings") {
                                SettingsScreen(vm, state) { nav.navigate(it) }
                            }
                            if (state.isOwner)
                                composable("settings/access") {
                                    AccessSettingsScreen(vm, state) { nav.navigate(it) }
                                }
                            composable("settings/app") { AppDiagnosticsScreen(vm) }
                            composable("settings/search") {
                                SettingsSearchScreen(
                                    vm = vm,
                                    state = state,
                                    open = { target ->
                                        nav.navigate(target) {
                                            popUpTo("settings/search") { inclusive = true }
                                            launchSingleTop = true
                                        }
                                    },
                                    back = { nav.popBackStack() },
                                )
                            }
                            composable("settings/notifications") {
                                Page { NotificationSettings(vm) }
                            }
                            composable("settings/account") {
                                Page { AccountSettings(vm, state) }
                            }
                            composable("settings/appearance") {
                                Page { AppearanceSettings(vm) }
                            }
                            if (state.isOwner)
                                composable("coding-agent-configuration/{provider}") { entry ->
                                    CodingAgentConfigurationScreen(
                                        vm,
                                        entry.arguments?.getString("provider").orEmpty(),
                                        null,
                                    ) {
                                        nav.popBackStack()
                                    }
                                }
                            if (state.isOwner)
                                composable("agents/{id}/configuration/{provider}") { entry ->
                                    CodingAgentConfigurationScreen(
                                        vm,
                                        entry.arguments?.getString("provider").orEmpty(),
                                        entry.arguments?.getString("id"),
                                    ) {
                                        nav.popBackStack()
                                    }
                                }
                            if (state.isOwner)
                                composable("authorize") {
                                    AuthorizeScreen(vm, state)
                                }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LoginScreen(vm: CairnViewModel, state: Workspace) {
    var email by rememberSaveable(state.origin) { mutableStateOf("") }
    // Verification codes never enter saved instance state.
    var code by remember(state.emailForCode) { mutableStateOf("") }
    var hasProviders by remember(state.origin) { mutableStateOf(false) }
    var resendCooldown by rememberSaveable(state.origin) { mutableIntStateOf(0) }
    fun changeEmail() {
        resendCooldown = 0
        vm.changeEmail()
    }
    LaunchedEffect(state.emailForCode, resendCooldown) {
        if (state.emailForCode != null && resendCooldown > 0) {
            delay(1000)
            resendCooldown--
        }
    }
    AuthBackdrop {
        Box(
            Modifier.fillMaxSize()
                .systemBarsPadding()
                .imePadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 24.dp),
            contentAlignment = Alignment.Center,
        ) {
            Column(
                Modifier.widthIn(max = 440.dp).fillMaxWidth(),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(20.dp),
            ) {
                Wordmark()
                AuthCard {
                    if (state.origin.isBlank()) {
                        Heading(
                            "Bienvenue dans Cairn",
                            "Beacon n’est pas configuré dans cette version de l’application.",
                        )
                    } else if (state.emailForCode == null) {
                        Heading(
                            "Bienvenue dans Cairn",
                            "Connectez-vous à votre compte Cairn.",
                        )
                        ProviderButtons(vm, state) { hasProviders = it }
                        if (hasProviders) AuthDivider("ou par e-mail")
                        OutlinedTextField(
                            email,
                            { email = it },
                            Modifier.fillMaxWidth(),
                            label = { Text("Adresse e-mail") },
                            placeholder = { Text("vous@exemple.fr") },
                            singleLine = true,
                            shape = androidx.compose.foundation.shape.RoundedCornerShape(12.dp),
                            keyboardOptions =
                                androidx.compose.foundation.text.KeyboardOptions(
                                    keyboardType = androidx.compose.ui.text.input.KeyboardType.Email
                                ),
                        )
                        Button(
                            onClick = {
                                vm.perform {
                                    requestEmailCode(email)
                                    resendCooldown = 30
                                }
                            },
                            enabled = email.isNotBlank() && !state.busy,
                            shape = androidx.compose.foundation.shape.RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        ) {
                            Text("Recevoir un code")
                        }
                    } else {
                        Heading(
                            "Vérifiez vos e-mails",
                            "Saisissez le code à 8 chiffres envoyé à :",
                        )
                        Surface(
                            onClick = ::changeEmail,
                            enabled = !state.busy,
                            shape = androidx.compose.foundation.shape.CircleShape,
                            color = MaterialTheme.colorScheme.surfaceContainer,
                            border =
                                androidx.compose.foundation.BorderStroke(
                                    1.dp,
                                    MaterialTheme.colorScheme.outlineVariant,
                                ),
                        ) {
                            Row(
                                Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    state.emailForCode,
                                    style = MaterialTheme.typography.labelLarge,
                                    color = MaterialTheme.colorScheme.onSurface,
                                    maxLines = 1,
                                    overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                                )
                                Icon(
                                    AuthIcons.Pencil,
                                    "Changer d’adresse e-mail",
                                    Modifier.size(14.dp),
                                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                        OtpCodeField(
                            label = "Code reçu par e-mail",
                            value = code,
                            onValueChange = { code = it },
                            enabled = !state.busy,
                        )
                        Text(
                            "Un code est valable jusqu’à 10 minutes après son envoi. Cairn en envoie un nouveau après l’expiration du précédent.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Button(
                            onClick = {
                                vm.perform {
                                    verifyEmailCode(code)
                                    code = ""
                                }
                            },
                            enabled = code.length == EMAIL_CODE_LENGTH && !state.busy,
                            shape = androidx.compose.foundation.shape.RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        ) {
                            Text("Se connecter")
                        }
                        Row(
                            Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            TextButton(
                                onClick = {
                                    vm.perform {
                                        requestEmailCode(state.emailForCode)
                                        resendCooldown = 30
                                    }
                                },
                                enabled = !state.busy && resendCooldown == 0,
                            ) {
                                Text(
                                    if (resendCooldown > 0) "Réessayer dans ${resendCooldown} s"
                                    else "Demander un code"
                                )
                            }
                            TextButton(onClick = ::changeEmail, enabled = !state.busy) {
                                Text("Changer d’adresse e-mail")
                            }
                        }
                    }
                    if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    state.error?.let { ErrorNotice(it, vm::clearMessage) }
                }
                Text(
                    "Les exécutions continuent sur vos installations lorsque l’application est fermée.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                    modifier = Modifier.padding(horizontal = 8.dp),
                )
            }
        }
    }
}

@Composable
fun RunCard(run: Run, open: (String) -> Unit) {
    SignalCard(
        Modifier.fillMaxWidth(),
        onClick = { open(run.id) },
        padding = PaddingValues(14.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            RunStatusTile(runPresentationStatus(run))
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    run.title,
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 2,
                    overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                )
                Text(
                    "${date(run.createdAt)} · ${duration(run)}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Spacer(Modifier.width(8.dp))
            Status(runPresentationStatus(run))
        }
    }
}

/** Square status mark shared by run history rows. */
@Composable
internal fun RunStatusTile(status: String, size: androidx.compose.ui.unit.Dp = 34.dp) {
    val tint =
        when (status) {
            "succeeded" -> signal.success
            "failed",
            "interrupted" -> signal.attention
            "suspended-exclusive" -> signal.warning
            "running",
            "queued" -> MaterialTheme.colorScheme.primary
            else -> MaterialTheme.colorScheme.onSurfaceVariant
        }
    Box(
        Modifier.size(size)
            .clip(androidx.compose.foundation.shape.RoundedCornerShape(10.dp))
            .background(tint.copy(alpha = 0.14f)),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            when (status) {
                "succeeded" -> CairnIcons.Check
                "failed",
                "interrupted" -> CairnIcons.Close
                "running",
                "queued" -> CairnIcons.Play
                else -> CairnIcons.Pause
            },
            null,
            Modifier.size(size * 0.45f),
            tint = tint,
        )
    }
}
