@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
)

package build.cairn.app.ui

import androidx.activity.compose.LocalOnBackPressedDispatcherOwner
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.NavGraphBuilder
import androidx.navigation.compose.*
import androidx.navigation.navArgument
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.app.diagnostics.PerfConnection
import build.cairn.app.diagnostics.PerfScreen
import build.cairn.app.diagnostics.Performance
import build.cairn.app.system.SharedContent
import build.cairn.app.system.publishShortcuts
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

// Keep the navigation bar inside the chat canvas. Only the controls need its bottom
// inset. Scaffold already accounts for the IME and continues to position the snackbar.
internal val LocalChatBottomInset = compositionLocalOf { 0.dp }

@Composable
private fun WorkspaceBody(
    padding: PaddingValues,
    chat: Boolean,
    /** The page keeps clear of the system bars that this padding leaves to it. */
    newChat: Boolean,
    content: @Composable ColumnScope.() -> Unit,
) {
    val bodyPadding =
        remember(padding, chat) {
            if (chat)
                object : PaddingValues by padding {
                    override fun calculateBottomPadding() = 0.dp
                }
            else padding
        }
    val bottom = if (chat) padding.calculateBottomPadding() else 0.dp
    CompositionLocalProvider(LocalChatBottomInset provides bottom) {
        Column(
            Modifier.padding(bodyPadding)
                .then(if (newChat) Modifier.consumeWindowInsets(bodyPadding) else Modifier),
            content = content,
        )
    }
}

/** Top-level destinations reached from the dock; everything else is a pushed screen. */
private val topLevel = setOf("fil", "agents", "rules", "atelier")
private const val NEW_CHAT_ROUTE = "new-chat?agent={agent}&project={project}&draft={draft}"
private const val RULES_ROUTE = "rules?agent={agent}&instance={instance}&rule={rule}"
private const val JOIN_LATEST = "search-join-latest"
private const val NEW_CHAT_FOCUS_REQUEST = "new-chat-focus-request"

/** How long a page takes to replace another; a new conversation is quicker. */
private const val PAGE_MS = 700

private val NavBackStackEntry.newChat
    get() = destination.route == NEW_CHAT_ROUTE

/** The dock's field folds away while the reader scrolls down, and returns on the way up. */
@Stable
internal class DockScroll(
    /** Pixels to travel before the field moves. */
    private val distance: Float
) : NestedScrollConnection {
    var shown by mutableStateOf(true)
        private set

    private var travelled = 0f

    fun show() {
        shown = true
        travelled = 0f
    }

    override fun onPostScroll(
        consumed: Offset,
        available: Offset,
        source: NestedScrollSource,
    ): Offset {
        // Pulling down at the top, or on a list that became too short to scroll.
        if (available.y > 0f) show()
        if (consumed.y == 0f) return Offset.Zero

        // A change of direction starts over, so a trembling finger never moves the field.
        if (consumed.y * travelled < 0) travelled = 0f
        travelled += consumed.y
        if (travelled < -distance) shown = false else if (travelled > distance) shown = true
        return Offset.Zero
    }
}

/** Screens that take the whole height, without the dock. */
private fun focusedRoute(route: String) =
    route.startsWith("chat/") ||
        route.startsWith("new-chat") ||
        route.startsWith("agents/") ||
        route.startsWith("mcps/") ||
        route.startsWith("coding-agent-configuration/") ||
        route == "search" ||
        route == "authorize" ||
        route.startsWith("settings") ||
        route.startsWith("projects/") ||
        route.startsWith("rules/edit/")

/** Pages that scroll behind the dock and take its height themselves. */
private val behindDock =
    topLevel + setOf("projects", "connections", "plugins", "mcps", "skills", "nodes")

internal fun dockSelection(route: String): String {
    val page = route.substringBefore('?')
    return when {
        page in topLevel -> page
        page.startsWith("agents/") -> "agents"
        page.startsWith("rules/") -> "rules"
        page.startsWith("chat/") || page.startsWith("new-chat") || page == "search" -> "fil"
        else -> "atelier"
    }
}

/** The rule an editor just saved, for the page that opened it. */
private const val SAVED_RULE = "savedRule"

private fun tabRoot(tab: String) = if (tab == "rules") RULES_ROUTE else tab

private fun NavController.holds(route: String) =
    try {
        getBackStackEntry(route)
        true
    } catch (_: IllegalArgumentException) {
        false
    }

/**
 * The tab the open page belongs to: the one it was opened from, whatever the page. Rules come last,
 * since other tabs link to them.
 */
private fun NavController.openTab(route: String): String =
    if (route == "fil") route
    else listOf("agents", "atelier", "rules").find { holds(tabRoot(it)) } ?: dockSelection(route)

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
    shared: SharedContent? = null,
    consumedShared: () -> Unit = {},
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
                shared,
                consumedShared,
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
    shared: SharedContent?,
    consumedShared: () -> Unit,
) {
    PerformanceUpload(vm, state)
    val analyticsEnabled by vm.analyticsEnabled.collectAsStateWithLifecycle(initialValue = null)
    LaunchedEffect(analyticsEnabled) {
        analyticsEnabled?.let { Analytics.setEnabled(it, recordChange = false) }
    }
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
        UnreachableScreen(state) { vm.perform { retrySession() } }
        return
    }
    if (!state.session.authenticated) {
        LoginScreen(vm, state)
        return
    }
    val passkeyOffer by vm.passkeyOffer.collectAsStateWithLifecycle()
    if (passkeyOffer != null && passkeyOffer == state.session.account?.id) {
        PasskeyOfferScreen(vm, state)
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
                Box(Modifier.fillMaxSize()) {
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
                    SnackbarHost(
                        snackbar,
                        Modifier.align(Alignment.BottomCenter).systemBarsPadding().imePadding(),
                    )
                }
            }
        }
    }
    var approvedTarget by
        remember(targetChat, targetCacheScope, targetAccount) { mutableStateOf(false) }
    LaunchedEffect(targetChat, targetCacheScope, targetAccount, state.session.account?.id) {
        if (targetChat.isNotBlank()) {
            val starts = targetChat.startsWith(NEW_CHAT_TARGET)
            try {
                // The widget starts a conversation wherever the person last was.
                approvedTarget =
                    (starts && targetCacheScope.isBlank()) ||
                        vm.openNotification(targetCacheScope, targetAccount)
                if (!approvedTarget) {
                    vm.notify(
                        if (starts) "Ce raccourci ne correspond plus à une installation accessible."
                        else "Cette notification ne correspond plus à une installation accessible."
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
        Box(Modifier.fillMaxSize()) {
            NoInstallationScreen(vm, state)
            SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).systemBarsPadding())
        }
        return
    }
    val installation = checkNotNull(state.installation)
    // No installation row above the workspace: each screen's own header shows it, and only the
    // workspace Scaffold (or the offline page below) applies the system bar insets.
    key(installation.id, installation.role, state.session.csrf) {
        if (!installation.online || installation.updateRequired || state.protocolError != null) {
            Box(Modifier.fillMaxSize()) {
                UnavailableInstallationScreen(vm, state, pushReenrollmentRequired)
                SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).systemBarsPadding())
            }
        } else
            WorkspaceApp(
                vm,
                state,
                snackbar,
                if (approvedTarget) targetChat else "",
                targetCacheScope,
                consumedTarget,
                pushReenrollmentRequired,
                shared,
                consumedShared,
            )
    }
}

@Composable
internal fun PushReenrollmentNotice() {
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
    shared: SharedContent?,
    consumedShared: () -> Unit,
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

    fun openAccount() = nav.navigate("settings/account") { launchSingleTop = true }

    val backStack by nav.currentBackStackEntryAsState()
    val route = backStack?.destination?.route ?: "fil"
    val performanceScreen = PerfScreen.fromRoute(route)
    SideEffect { Performance.screen = performanceScreen }
    LaunchedEffect(route) {
        Analytics.trackScreen(route)
    }
    LifecycleStartEffect(Unit) {
        onStopOrDispose { Analytics.flushAsync() }
    }
    // Shared by the Fil and by the conversations started from it.
    var filProject by rememberSaveable { mutableStateOf<String?>(null) }
    val backdrop = rememberPageBackdrop()
    val launcher = remember { ComposerLauncher() }
    val foldDistance = with(LocalDensity.current) { 24.dp.toPx() }
    val dockScroll = remember(foldDistance) { DockScroll(foldDistance) }
    LaunchedEffect(filProject) { dockScroll.show() }
    // A deleted project no longer filters the Fil.
    LaunchedEffect(state.knownProjects) {
        if (state.knownProjects?.none { it.id == filProject } == true) filProject = null
    }
    LaunchedEffect(route) {
        dockScroll.show()
        if (!route.startsWith("new-chat")) launcher.forget()
        // A page opened over a new conversation leaves the same page behind it.
        if (!nav.holds(NEW_CHAT_ROUTE)) backdrop.clear()
    }
    LaunchedEffect(backStack?.id) {
        backStack?.let { if (it.destination.route == NEW_CHAT_ROUTE) backdrop.shownBy(it.id) }
    }
    var focusedContent by remember(route) { mutableStateOf(false) }
    // The entries showing a page of their own: two of them can share a route.
    val openPages = remember { mutableStateMapOf<String, Unit>() }
    val focused = focusedContent || backStack?.id in openPages || focusedRoute(route)
    val selected = remember(backStack) { nav.openTab(route) }
    val backPress = LocalOnBackPressedDispatcherOwner.current?.onBackPressedDispatcher
    val conversations = rememberFilConversations(vm, state)
    val feed =
        buildFeed(
            conversations.state?.chats.orEmpty().filter { it.lifecycle == "active" },
            vm.localReads,
            usable = state.usableAgents,
        )
    val attention = filAttention(feed)

    /** Only a tab is restored: what was opened from the Fil would be kept for nothing. */
    fun leavesTab() = nav.openTab(nav.currentDestination?.route.orEmpty()) != "fil"

    fun restoreTab(target: String) {
        val leaving = leavesTab()
        nav.navigate(target) {
            popUpTo("fil") { saveState = leaving }
            launchSingleTop = true
            restoreState = true
        }
    }

    fun navigate(target: String) {
        dockScroll.show()
        // The Fil is always below: opening it again would restore the page just left.
        if (target == "fil") {
            if (nav.currentDestination?.route == "fil") return
            if (!nav.popBackStack("fil", inclusive = false, saveState = leavesTab()))
                nav.navigate("fil")
            return
        }

        // The open tab goes back one page, so an editor can still ask before losing changes.
        val current = nav.currentDestination?.route.orEmpty()
        if (nav.openTab(current) == target && nav.holds(tabRoot(target))) {
            if (current != tabRoot(target)) backPress?.onBackPressed()
            return
        }

        restoreTab(target)
    }

    /** A page still fading out must not close the one below it as well. */
    fun close(entry: NavBackStackEntry) {
        if (nav.currentBackStackEntry?.id == entry.id) nav.popBackStack()
    }

    /**
     * A link to a dock destination selects its tab and shows that very page, above whatever was
     * left open there: an unsaved editor stays one step back.
     */
    fun follow(target: String) {
        if (target !in topLevel || target == "fil") {
            if (target == "fil") navigate(target) else nav.navigate(target)
            return
        }

        val root = tabRoot(target)
        if (nav.currentDestination?.route == root) return
        dockScroll.show()
        restoreTab(target)
        if (nav.currentDestination?.route != root) nav.navigate(target)
    }

    /** Every new conversation unfolds over the page behind it, in the Fil's project by default. */
    fun startNew(agent: String, project: String = "") {
        val place =
            allowedProject(
                state.agents,
                state.knownProjects,
                agent,
                project.ifEmpty { filProject.orEmpty() },
            )
        if (!route.startsWith("new-chat")) backdrop.request()
        launcher.launch()
        nav.navigate("new-chat?agent=${segment(agent)}&project=${segment(place)}&draft=") {
            launchSingleTop = true
        }
    }

    fun focusComposer() {
        val savedState = nav.currentBackStackEntry?.savedStateHandle ?: return
        savedState[NEW_CHAT_FOCUS_REQUEST] = (savedState.get<Int>(NEW_CHAT_FOCUS_REQUEST) ?: 0) + 1
    }

    val mainUsable =
        state.agents.any { it.id == MAIN_AGENT_ID } &&
            canUseAgent(state.usableAgents, MAIN_AGENT_ID)

    /** The main agent writes rules: these words wait in a new conversation with it. */
    fun askMain(text: String) {
        val draft = newDraftKey()
        vm.chatDrafts[draft] = ChatDraft(text = safeDraftText(text))
        backdrop.request()
        launcher.launch()
        nav.navigate("new-chat?agent=$MAIN_AGENT_ID&project=&draft=${segment(draft)}")
        focusComposer()
    }

    fun create() {
        // Without both lists there is nothing to propose yet: the page does it once they load.
        val loaded = state.agents.isNotEmpty() && state.knownProjects != null
        startNew(if (loaded) proposedAgent(state, filProject) else "")
        focusComposer()
    }

    LaunchedEffect(targetChat, vm.api.cacheScope) {
        val starts = targetChat.startsWith(NEW_CHAT_TARGET)
        val here = targetCacheScope == vm.api.cacheScope || (starts && targetCacheScope.isBlank())
        if (starts && here) {
            val (source, agent) = targetChat.removePrefix(NEW_CHAT_TARGET).split('/')
            // A request meant for one agent never goes to another in silence. Without the
            // lists after a while, such as offline, the page opens and checks once they load.
            val loaded =
                if (agent.isEmpty()) null
                else
                    withTimeoutOrNull(10_000) {
                        vm.state.first { !it.busy && it.agents.isNotEmpty() }
                    }
            if (agent.isEmpty()) create()
            else if (
                loaded != null &&
                    (loaded.agents.none { it.id == agent } ||
                        !canUseAgent(loaded.usableAgents, agent))
            ) {
                vm.notify("Cet agent n’est plus accessible.")
                consumedTarget()
                return@LaunchedEffect
            } else {
                startNew(agent)
                focusComposer()
            }
            Analytics.track("quick_entry_opened", mapOf("source" to source))
            consumedTarget()
        } else if (targetChat.isNotBlank() && here) {
            val target = notificationRoute(targetChat)
            if (target == "fil") navigate(target)
            else
                nav.navigate(target) {
                    val current = nav.currentDestination?.route
                    if (current == "chat/{id}") {
                        popUpTo(current) { inclusive = true }
                    }
                    // A rule opens above the list being read: Back returns to it.
                    launchSingleTop = !target.startsWith("rules?")
                }
            consumedTarget()
        }
    }

    LaunchedEffect(shared) {
        val content = shared ?: return@LaunchedEffect
        // Opening the installation clears its drafts: a share arrives after.
        vm.state.first { !it.busy }
        val draft =
            try {
                vm.draftShared(content)
            } catch (error: Exception) {
                vm.report(error)
                consumedShared()
                return@LaunchedEffect
            }
        backdrop.request()
        launcher.launch()
        nav.navigate("new-chat?agent=&project=&draft=${segment(draft)}") {
            popUpTo(NEW_CHAT_ROUTE) { inclusive = true }
        }
        focusComposer()
        Analytics.track(
            "quick_entry_opened",
            mapOf("source" to "share", "has_files" to content.files.isNotEmpty()),
        )
        consumedShared()
    }

    val recentAgents =
        remember(conversations.state?.chats, state.agents, state.projects, state.usableAgents) {
            shortcutAgents(conversations.state?.chats.orEmpty(), state)
        }
    val shortcutPortraits = remember(vm.api) { PortraitLoader(vm.api) }
    LaunchedEffect(vm.api, recentAgents) {
        val portraits = buildMap {
            for (agent in recentAgents) try {
                shortcutPortraits.load(agent)?.let { put(agent.id, it.asAndroidBitmap()) }
            } catch (error: Exception) {
                if (error is CancellationException) throw error
                // Its initial stands in for a portrait that cannot be read.
            }
        }
        val scope = vm.api.cacheScope
        withContext(Dispatchers.Default) {
            publishShortcuts(
                browserContext.applicationContext,
                scope,
                state.session.account?.id.orEmpty(),
                recentAgents,
                portraits,
                state.agents.filter { canUseAgent(state.usableAgents, it.id) },
            )
        }
    }
    CompositionLocalProvider(
        LocalFocusMode provides { focusedContent = it },
        LocalSnackbar provides snackbar,
        LocalAgentPortraits provides rememberAgentPortraits(vm, state),
        LocalFilSnapshot provides conversations,
        LocalFilAttention provides attention,
        LocalPageBackdrop provides backdrop.picture,
        LocalComposerLauncher provides launcher,
    ) {
        BoxWithConstraints(
            Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)
        ) {
            val wide = maxWidth >= 700.dp
            // A phone on its side: every destination has to fit.
            val short = maxHeight < 400.dp
            Row {
                if (wide && !focusedContent)
                    NavigationRail(
                        Modifier.fillMaxHeight(),
                        containerColor = MaterialTheme.colorScheme.background,
                        header = {
                            if (!short) Spacer(Modifier.height(16.dp))
                            RoundAction(
                                "Nouvelle conversation",
                                CairnIcons.Plus,
                                container = MaterialTheme.colorScheme.primary,
                                content = MaterialTheme.colorScheme.onPrimary,
                                outlined = false,
                                size = 52.dp,
                                onClick = ::create,
                            )
                            if (!short) Spacer(Modifier.height(8.dp))
                        },
                    ) {
                        Column(
                            Modifier.weight(1f).verticalScroll(rememberScrollState()),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(4.dp),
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
                    }
                Scaffold(
                    modifier = Modifier.weight(1f).imePadding(),
                    containerColor = MaterialTheme.colorScheme.background,
                    snackbarHost = { SnackbarHost(snackbar) },
                    bottomBar = {
                        // The touched field stays until the composer stands in its place.
                        val leaving = launcher.waiting && launcher.origin?.dock == true
                        if (!wide && (leaving || (!focused && !WindowInsets.isImeVisible)))
                            CairnDock(
                                selected,
                                ::navigate,
                                ::create,
                                Modifier.navigationBarsPadding(),
                                attention,
                                state.agents
                                    .find {
                                        it.id == proposedAgent(state, filProject)
                                    }
                                    ?.let { DockAgent(it.name, it.id) },
                                showField =
                                    leaving ||
                                        (route.substringBefore('?') in topLevel &&
                                            dockScroll.shown),
                            )
                    },
                ) { padding ->
                    val newChat = route.startsWith("new-chat")
                    // A new conversation keeps the place of the page behind it, which is still
                    // drawn as it opens and as it closes.
                    val behind = remember { mutableStateOf(true) }
                    val full =
                        if (newChat) behind.value
                        else route.startsWith("chat/") || route.substringBefore('?') in behindDock
                    SideEffect { behind.value = full }
                    // It is still drawn while it leaves, after the route has changed.
                    val drawn by nav.visibleEntries.collectAsState()
                    WorkspaceBody(
                        padding,
                        chat = full,
                        newChat = newChat || drawn.any { it.newChat },
                    ) {
                        if (pushReenrollmentRequired) PushReenrollmentNotice()
                        if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                        ConnectionLostNotice(state.connectionLost)
                        if (route != "authorize")
                            state.error?.let { ErrorNotice(it, vm::clearMessage) }
                        NavHost(
                            nav,
                            "fil",
                            Modifier.weight(1f).nestedScroll(dockScroll).then(backdrop.modifier),
                            enterTransition = { fadeIn(tween(PAGE_MS)) },
                            exitTransition = {
                                when {
                                    // The new conversation covers it, once it is laid out.
                                    launcher.waiting -> fadeOut(snap(PAGE_MS))
                                    targetState.newChat -> fadeOut(tween(NEW_CHAT_ENTER_MS))
                                    else -> fadeOut(tween(PAGE_MS))
                                }
                            },
                            popEnterTransition = {
                                val soon = initialState.newChat
                                fadeIn(tween(if (soon) NEW_CHAT_ENTER_MS else PAGE_MS))
                            },
                            // The default predictive back only scales the leaving screen, so its
                            // content stayed opaque while the screen below faded in.
                            predictivePopExitTransition = {
                                scaleOut(targetScale = 0.7f) + fadeOut(tween(PAGE_MS))
                            },
                        ) {
                            composable("fil") {
                                FilScreen(
                                    vm,
                                    state,
                                    openChat = { nav.navigate("chat/$it") },
                                    openConnections = ::openConnections,
                                    search = { nav.navigate("search") },
                                    openAccount = ::openAccount,
                                    openSettings = ::openSettings,
                                    project = filProject,
                                    chooseProject = { filProject = it },
                                    filtered = dockScroll::show,
                                )
                            }
                            composable("search") { entry ->
                                // Coming back from a conversation started here is not a new search.
                                var counted by rememberSaveable { mutableStateOf(false) }
                                LaunchedEffect(Unit) {
                                    if (!counted) Analytics.track("search_opened")
                                    counted = true
                                }
                                SearchScreen(
                                    vm,
                                    state,
                                    back = { close(entry) },
                                    openChat = { nav.navigate("chat/$it") { popUpTo("fil") } },
                                    joinLatest = {
                                        nav.navigate("chat/$it") { popUpTo("fil") }
                                        nav.currentBackStackEntry
                                            ?.savedStateHandle
                                            ?.set(JOIN_LATEST, true)
                                    },
                                    newChat = { startNew(it) },
                                    openAgent = {
                                        // A member only has the list: it must hold the agent found.
                                        if (!state.isOwner) filProject = null
                                        follow("agents")
                                        if (state.isOwner) nav.navigate("agents/${segment(it)}")
                                    },
                                    open = {
                                        if (it in topLevel) follow(it)
                                        // A rule is a page to read: Back returns to the results.
                                        else if (it.startsWith("rules?")) nav.navigate(it)
                                        else nav.navigate(it) { popUpTo("fil") }
                                    },
                                )
                            }
                            composable("chat/{id}") { entry ->
                                val joinLatest =
                                    remember(entry) {
                                        entry.savedStateHandle.remove<Boolean>(JOIN_LATEST) == true
                                    }
                                CompositionLocalProvider(LocalJoinLatest provides joinLatest) {
                                    ChatScreen(
                                        vm,
                                        state,
                                        entry.arguments?.getString("id"),
                                        openChat = {
                                            val previous = nav.previousBackStackEntry
                                            if (
                                                previous?.destination?.route == "chat/{id}" &&
                                                    previous.arguments?.getString("id") == it
                                            ) {
                                                nav.popBackStack()
                                            } else nav.navigate("chat/$it") { popUpTo("fil") }
                                        },
                                        // Keep the comparison and its reading position on Back.
                                        openCandidate = { nav.navigate("chat/$it") },
                                        back = { nav.popBackStack("fil", inclusive = false) },
                                        create = ::create,
                                        openConnections = ::openConnections,
                                        openSettings = ::openSettings,
                                        openTab = ::follow,
                                        filProject = filProject,
                                        chooseFilProject = { filProject = it },
                                    )
                                }
                            }
                            composable(
                                NEW_CHAT_ROUTE,
                                enterTransition = {
                                    // The composer plays its own arrival from the touched field.
                                    if (launcher.waiting) EnterTransition.None
                                    else fadeIn(tween(NEW_CHAT_ENTER_MS))
                                },
                                popExitTransition = { fadeOut(tween(NEW_CHAT_EXIT_MS)) },
                            ) { entry ->
                                val composerFocusRequest by
                                    entry.savedStateHandle
                                        .getStateFlow(NEW_CHAT_FOCUS_REQUEST, 0)
                                        .collectAsStateWithLifecycle()
                                // Another draft is another page, even when the entry is reused.
                                key(
                                    entry.arguments?.getString("agent"),
                                    entry.arguments?.getString("project"),
                                    entry.arguments?.getString("draft"),
                                ) {
                                    val chosen = entry.arguments?.getString("agent").orEmpty()
                                    ChatScreen(
                                        vm,
                                        state,
                                        null,
                                        initialAgent =
                                            chosen.takeIf {
                                                it.isNotEmpty() &&
                                                    canUseAgent(state.usableAgents, it)
                                            } ?: defaultAgent(state.usableAgents, state.agents),
                                        proposeAgent = chosen.isEmpty(),
                                        initialProject =
                                            entry.arguments?.getString("project").orEmpty(),
                                        composerFocusRequest = composerFocusRequest,
                                        openChat = {
                                            // Closed while the first message was being sent: stay
                                            // on the page behind.
                                            if (nav.currentBackStackEntry?.id == entry.id)
                                                nav.navigate("chat/$it") { popUpTo("fil") }
                                        },
                                        back = { nav.popBackStack("fil", inclusive = false) },
                                        create = ::create,
                                        leave = { close(entry) },
                                        openConnections = ::openConnections,
                                        openSettings = ::openSettings,
                                        openTab = ::follow,
                                        filProject = filProject,
                                        chooseFilProject = { filProject = it },
                                        initialDraft =
                                            entry.arguments?.getString("draft").orEmpty(),
                                        openDraft = { draft ->
                                            backdrop.handOver()
                                            nav.navigate(
                                                "new-chat?agent=&project=&draft=${segment(draft)}"
                                            ) {
                                                popUpTo(NEW_CHAT_ROUTE) { inclusive = true }
                                            }
                                        },
                                    )
                                }
                            }
                            composable(
                                RULES_ROUTE,
                                arguments =
                                    listOf(
                                        navArgument("agent") { defaultValue = "" },
                                        navArgument("instance") { defaultValue = "" },
                                        navArgument("rule") { defaultValue = "" },
                                    ),
                            ) { entry ->
                                val agent = entry.arguments?.getString("agent").orEmpty()
                                val instance = entry.arguments?.getString("instance").orEmpty()
                                val savedRule by
                                    entry.savedStateHandle
                                        .getStateFlow(SAVED_RULE, "")
                                        .collectAsStateWithLifecycle()
                                CompositionLocalProvider(
                                    LocalPageOpen provides
                                        { open ->
                                            if (open) openPages[entry.id] = Unit
                                            else openPages.remove(entry.id)
                                        }
                                ) {
                                    RulesScreen(
                                        vm,
                                        state,
                                        entry.arguments?.getString("rule").orEmpty(),
                                        agent,
                                        instance,
                                        scheduledChats = conversations.state?.chats.orEmpty(),
                                        openConversation = { nav.navigate("chat/${segment(it)}") },
                                        search = { nav.navigate("search") },
                                        openAccount = ::openAccount,
                                        openSettings = ::openSettings,
                                        leave = { close(entry) },
                                        savedRule = savedRule,
                                        savedRuleShown = {
                                            entry.savedStateHandle[SAVED_RULE] = ""
                                        },
                                        ask = ::askMain.takeIf { mainUsable },
                                    ) { id ->
                                        nav.navigate(
                                            "rules/edit/${id.ifBlank { "new" }}?agent=${segment(agent)}&instance=${segment(instance)}"
                                        )
                                    }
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
                                    ask = ::askMain.takeIf { mainUsable },
                                    saved = { saved ->
                                        // The editor only opens from the rules: they stay as they
                                        // were, with the saved rule open.
                                        nav.previousBackStackEntry
                                            ?.savedStateHandle
                                            ?.set(SAVED_RULE, saved)
                                        nav.popBackStack()
                                    },
                                    back = { nav.popBackStack() },
                                )
                            }
                            composable("atelier") {
                                SpaceScreen(
                                    vm,
                                    state,
                                    search = { nav.navigate("search") },
                                    openAccount = ::openAccount,
                                    openSettings = ::openSettings,
                                    navigate = ::follow,
                                )
                            }
                            composable("agents") {
                                AgentsScreen(
                                    vm,
                                    state,
                                    openAgent = { nav.navigate("agents/${segment(it)}") },
                                    chat = { startNew(it) },
                                    search = { nav.navigate("search") },
                                    openAccount = ::openAccount,
                                    openSettings = ::openSettings,
                                    project = filProject,
                                    chooseProject = { filProject = it },
                                )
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
                                        chat = { startNew(it) },
                                        navigate = ::follow,
                                        // The list may be showing a project it cannot use yet.
                                        created = {
                                            nav.popBackStack()
                                            nav.navigate("agents/${segment(it)}")
                                        },
                                        initialSection =
                                            entry.arguments?.getString("section").orEmpty(),
                                    )
                                }
                            composable("projects") { entry ->
                                ProjectsScreen(vm, state, back = { close(entry) }) {
                                    nav.navigate("projects/${segment(it)}")
                                }
                            }
                            composable("projects/{id}") { entry ->
                                val id = entry.arguments?.getString("id").orEmpty()
                                ProjectScreen(
                                    vm,
                                    state,
                                    id,
                                    back = { close(entry) },
                                    openChat = { nav.navigate("chat/${segment(it)}") },
                                    openConnections = ::openConnections,
                                    showInFil = {
                                        filProject = id
                                        follow("fil")
                                    },
                                    chat = { startNew(it, id) },
                                    navigate = ::follow,
                                )
                            }
                            // One page: the links to plugins and servers open it narrowed to them.
                            if (state.isOwner)
                                listOf(
                                        "connections?kind={kind}" to null,
                                        "plugins" to ConnectionKind.Services,
                                        "mcps" to ConnectionKind.Mcp,
                                    )
                                    .forEach { (pattern, kind) ->
                                        composable(pattern) { entry ->
                                            CompositionLocalProvider(
                                                LocalMcpBrowserTarget provides
                                                    {
                                                        browserHost.capture(entry.id)
                                                    }
                                            ) {
                                                ConnectionsScreen(
                                                    vm,
                                                    state,
                                                    kind
                                                        ?: ConnectionKind.of(
                                                            entry.arguments?.getString("kind")
                                                        ),
                                                    back = { close(entry) },
                                                    openChat = {
                                                        nav.navigate("chat/${segment(it)}")
                                                    },
                                                    navigate = ::follow,
                                                )
                                            }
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
                                            navigate = ::follow,
                                        )
                                    }
                                }
                            composable("skills") { entry ->
                                SkillsScreen(
                                    vm,
                                    state,
                                    back = { close(entry) },
                                    openAgent = { nav.navigate("agents/${segment(it)}") },
                                )
                            }
                            if (state.isOwner)
                                composable("plugins/{id}") { entry ->
                                    PluginScreen(
                                        vm,
                                        state,
                                        entry.arguments?.getString("id").orEmpty(),
                                        back = { close(entry) },
                                        openChat = { nav.navigate("chat/$it") },
                                        openAgents = { follow("agents") },
                                        openRules = {
                                            nav.navigate("rules?instance=${segment(it)}")
                                        },
                                    )
                                }
                            if (state.isOwner)
                                composable("nodes") { entry ->
                                    NodesScreen(
                                        vm,
                                        state,
                                        openChat = { nav.navigate("chat/$it") },
                                        openAgents = { follow("agents") },
                                        back = { close(entry) },
                                    )
                                }
                            composable("settings") { entry ->
                                SettingsScreen(vm, state, back = { close(entry) }, ::follow)
                            }
                            if (state.isOwner) ownerSettings(vm, state, ::close, ::follow)
                            composable("settings/app") { entry ->
                                AppDiagnosticsScreen(vm) { close(entry) }
                            }
                            composable("settings/search") {
                                SettingsSearchScreen(
                                    vm = vm,
                                    state = state,
                                    open = { target ->
                                        nav.popBackStack("settings/search", inclusive = true)
                                        follow(target)
                                    },
                                    back = { nav.popBackStack() },
                                )
                            }
                            composable("settings/notifications") { entry ->
                                SignalPage(
                                    "Notifications",
                                    back = { close(entry) },
                                    subtitle = "Cet appareil",
                                ) {
                                    NotificationSettings(vm)
                                }
                            }
                            composable("settings/account") { entry ->
                                SignalPage(
                                    "Compte et connexion",
                                    back = { close(entry) },
                                    subtitle = state.session.account?.email.orEmpty(),
                                ) {
                                    AccountSettings(vm, state)
                                }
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
                                composable("authorize") { entry ->
                                    // The scaffold already keeps clear of the system bars.
                                    Box(Modifier.consumeWindowInsets(padding)) {
                                        AuthorizeScreen(vm, state, close = { close(entry) })
                                    }
                                }
                        }
                    }
                }
            }
        }
    }
}

/** The installation's own settings, one page per subject. */
private fun NavGraphBuilder.ownerSettings(
    vm: CairnViewModel,
    state: Workspace,
    close: (NavBackStackEntry) -> Unit,
    navigate: (String) -> Unit,
) {
    composable("settings/coding-agents") { entry ->
        CodingAgentSettingsScreen(vm, back = { close(entry) }, navigate)
    }
    composable("settings/storage") { entry -> StorageSettingsScreen(vm) { close(entry) } }
    composable("settings/address") { entry -> WebAddressScreen(vm, state) { close(entry) } }
    composable("settings/server") { entry -> ServerScreen(vm, state) { close(entry) } }
    composable("settings/access") { entry ->
        AccessSettingsScreen(vm, state, back = { close(entry) }, navigate)
    }
    composable("settings/audit") { entry -> AuditScreen(vm) { close(entry) } }
}
