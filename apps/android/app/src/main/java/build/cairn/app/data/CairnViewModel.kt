package build.cairn.app.data

import android.app.Application
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.app.NotificationManagerCompat
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import build.cairn.app.BuildConfig
import build.cairn.app.analytics.Analytics
import build.cairn.app.analytics.PostHogOptions
import build.cairn.app.system.FollowService
import build.cairn.app.system.SharedContent
import build.cairn.app.system.cancelQuestionReplies
import build.cairn.app.system.clearShortcuts
import build.cairn.app.ui.newDraftKey
import build.cairn.contracts.AccountSignInMethod
import build.cairn.contracts.ConversationSnoozeAction
import build.cairn.contracts.GetInstallationOverviewInput
import build.cairn.contracts.ListMcpsInput
import build.cairn.contracts.ListModelsInput
import build.cairn.contracts.ListProjectsInput
import build.cairn.contracts.ListSkillsInput
import build.cairn.contracts.MarkReadInput
import build.cairn.contracts.ReadMark
import build.cairn.contracts.ReadTarget
import build.cairn.contracts.SetConversationSnoozeInput
import build.cairn.contracts.SnoozeTrigger
import build.cairn.contracts.getInstallationOverview
import build.cairn.contracts.listAccountMethods
import build.cairn.contracts.listAgents
import build.cairn.contracts.listMcps
import build.cairn.contracts.listModelAvailability
import build.cairn.contracts.listModels
import build.cairn.contracts.listProjects
import build.cairn.contracts.listSkills
import build.cairn.contracts.listUsableAgents
import build.cairn.contracts.markRead
import build.cairn.contracts.snoozeChat
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.updateAndGet
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import okhttp3.HttpUrl

fun body(vararg pairs: Pair<String, String>) = buildJsonObject {
    pairs.forEach { put(it.first, it.second) }
}

fun segment(value: String): String = java.net.URLEncoder.encode(value, "UTF-8").replace("+", "%20")

private fun ModelCatalog.withCachedInventory(cached: ModelCatalog): ModelCatalog =
    if (connected == true && stale && models.isEmpty()) copy(models = cached.models) else this

internal class McpSignIn(
    val id: String?,
    val pollKey: Any = Any(),
    val outcome: Outcome? = null,
) {
    enum class Result {
        CONNECTED,
        DENIED,
        FAILED,
        MISSING,
    }

    data class Outcome(val connectionId: String, val result: Result)
}

data class Workspace(
    val ready: Boolean = false,
    val origin: String = "",
    val session: Session = Session(),
    val installation: Installation? = null,
    val emailForCode: String? = null,
    val busy: Boolean = false,
    val signingOut: Boolean = false,
    /** The provider a sign-in, or an account link, is waiting for. */
    val signInProvider: AccountProvider? = null,
    val restoringSession: Boolean = false,
    val mcps: List<Mcp> = emptyList(),
    val modelCatalogs: Map<String, ModelCatalog> = emptyMap(),
    val error: String? = null,
    val notice: String? = null,
    /** The workspace could not be reached; cleared on its own once a request succeeds again. */
    val connectionLost: Boolean = false,
    val agents: List<Agent> = emptyList(),
    /** Whether [agents] was read: an empty list then means that there are none. */
    val agentsLoaded: Boolean = false,
    /** Agents a member may use; null for the owner, who uses every agent (ADR-0075). */
    val usableAgents: List<String>? = null,
    val projects: List<Project> = emptyList(),
    val projectsLoaded: Boolean = false,
    val skills: List<Skill> = emptyList(),
    /** Whether [skills] was read: an empty list then means that there are none. */
    val skillsLoaded: Boolean = false,
    val transportRoute: String = "relay",
    val protocolError: String? = null,
) {
    fun modelCatalog(provider: String): ModelCatalog =
        modelCatalogs[provider] ?: ModelCatalog(connected = true)

    /** Cached ACP rows identify accounts that the owner may have disconnected or revoked. */
    internal fun cachedModelCatalog(provider: String): ModelCatalog {
        val catalog = modelCatalog(provider)
        return if (provider == ACP) catalog.copy(models = emptyList()) else catalog
    }

    val isOwner: Boolean
        get() = installation?.role == InstallationRole.Owner

    /** Null until the projects load: an empty list then means that there are none. */
    val knownProjects: List<Project>?
        get() = projects.takeIf { projectsLoaded || it.isNotEmpty() }
}

class CairnViewModel
internal constructor(
    application: Application,
    private val vault: SessionVault,
    private val beaconOrigin: String,
    private val createApi: (HttpUrl, String?) -> CairnApi,
) : AndroidViewModel(application) {
    @JvmOverloads
    constructor(
        application: Application,
        vault: SessionVault = KeystoreSessionVault(application),
        beaconOrigin: String = defaultBeaconOrigin,
    ) : this(
        application,
        vault,
        beaconOrigin,
        { origin, installationId ->
            CairnApi(origin, vault, installationId = installationId)
        },
    )

    val historyCache = HistoryCache.encrypted(application)
    val ruleDrafts by lazy { RuleDraftStore.encrypted(application) }
    private val retentionPreferences = application.getSharedPreferences("conversation-cache", 0)

    /** Clears saved history when the server invalidates it. */
    suspend fun acceptCacheRevision(revision: String?) {
        if (revision == null) return
        val key = "history:${api.cacheScope}"
        val stored = retentionPreferences.getString(key, null)
        if (stored != revision) {
            if (stored != null) historyCache.clear()
            retentionPreferences.edit().putString(key, revision).apply()
        }
    }

    private val readsAhead = ReadAhead(historyCache, viewModelScope)

    /**
     * Reads a conversation ahead of opening it, as a pressed Fil row or a pager neighbour does,
     * when online and it has no saved copy. Returns the read, which opening the conversation can
     * wait for.
     */
    fun readAhead(
        chatId: String,
        press: Boolean = false,
    ): kotlinx.coroutines.Deferred<CachedHistory?>? {
        val api = connection ?: return null
        val workspace = state.value
        if (
            !workspace.session.authenticated ||
                workspace.signingOut ||
                workspace.installation?.online != true
        )
            return null
        val key = historyCache.key(api.cacheScope, api.csrf, savedChatPath(chatId))
        return readsAhead.start(key, press) {
            if (connection === api) api.readOpening(chatId) else null
        }
    }

    /** The read ahead in progress for a saved stream path, if any. */
    fun pendingReadAhead(path: String): kotlinx.coroutines.Deferred<CachedHistory?>? =
        connection?.let {
            readsAhead.pending(historyCache.key(it.cacheScope, it.csrf, path))
        }

    val files = Files(application)
    internal var visualDraft by mutableStateOf<VisualDraft?>(null)
    internal val dictations = Dictations(application, viewModelScope)
    val chatDrafts = mutableMapOf<String, ChatDraft>()
    private val receipts = androidx.compose.runtime.mutableStateMapOf<String, DraftReceipt>()

    internal fun receiptFor(key: String, submissionId: String): DraftReceipt? =
        receipts[key]?.takeIf { it.id == submissionId }

    // Retained pages may still try to save on disposal after deletion.
    private val deletedChatDrafts = mutableSetOf<String>()

    internal fun hasComposerTools(key: String) =
        dictations[key] != null || visualDraft?.draftKey == key

    internal fun discardComposerTools(key: String) {
        dictations.cancel(key)
        if (visualDraft?.draftKey == key) visualDraft = null
    }

    fun discardDeletedChatDraft(chatId: String) {
        deletedChatDrafts.add(chatId)
        receipts.remove(chatId)
        discardComposerTools(chatId)
        chatDrafts.remove(chatId)?.let { files.discard(it.attachments) }
    }

    /** The installation and account whose drafts are kept; a page left from another writes none. */
    var draftScope = ""
        private set

    fun canSaveChatDraft(key: String, scope: String): Boolean =
        scope == draftScope &&
            key !in deletedChatDrafts &&
            state.value.session.authenticated &&
            !state.value.signingOut

    /**
     * The first message of a conversation this device just created, handed to its screen so the
     * conversation opens on it rather than on a loading outline, even when the screen is composed
     * again while it opens.
     */
    val firstMessages = mutableMapOf<String, FirstMessage>()

    /** Drafts of the first messages being sent: no other page may pick them up meanwhile. */
    var sendingDrafts by mutableStateOf(emptySet<String>())
        private set

    /** Changes when a send moved on after its page closed: a reopened page follows its draft. */
    var draftRevision by mutableIntStateOf(0)
        private set

    suspend fun sendingDraft(key: String, send: suspend () -> Unit) {
        sendingDrafts += key
        try {
            send()
        } finally {
            sendingDrafts -= key
        }
    }

    /**
     * What a first message already reached, so sending it again, even from another page, neither
     * creates another conversation nor repeats the message.
     */
    fun draftProgress(key: String, open: Boolean, change: (ChatDraft) -> ChatDraft) {
        val held = chatDrafts[key] ?: return
        chatDrafts[key] = change(held).copy(page = held.page.takeIf { open }.orEmpty())
        if (!open) draftRevision++
    }

    /** A rotated page can still hold this reservation after its original writer finishes. */
    internal fun draftSent(key: String, receipt: DraftReceipt, open: Boolean) {
        val held = chatDrafts[key]?.takeIf { it.submissionId == receipt.id } ?: return
        receipts[key] = receipt
        // A text-only comparison cannot have submitted any pending capture or dictation.
        if (!receipt.isComparison) discardComposerTools(key)
        chatDrafts[key] =
            receipt.remaining(held).copy(page = if (open || held.page == null) held.page else "")
        if (!open) draftRevision++
    }

    /** Writes what another app shared as the first message of a conversation to start. */
    internal suspend fun draftShared(content: SharedContent): String {
        val kept = content.files.take(MAX_MESSAGE_ATTACHMENTS)
        val (accepted, refused) =
            files.stageAll(emptyList(), kept, content.mediaType, skipUnreadable = true)
        if (kept.size < content.files.size) notify("Seuls les 8 premiers fichiers sont joints.")
        val key = newDraftKey()
        chatDrafts[key] =
            ChatDraft(
                text = safeDraftText(content.text),
                attachments = accepted,
                rejected = refused,
            )
        return key
    }

    /** How many pages show each draft: a page fading out may overlap the next one. */
    private val shownDrafts = mutableMapOf<String, Int>()

    /** Conversations whose first message left after another page of the same draft took over. */
    val sentDrafts = androidx.compose.runtime.mutableStateMapOf<String, String>()

    internal val comparisonReceipts = ComparisonReceipts(application)

    fun showDraft(key: String) {
        shownDrafts[key] = (shownDrafts[key] ?: 0) + 1
    }

    fun hideDraft(key: String) {
        val left = (shownDrafts[key] ?: 1) - 1
        if (left > 0) shownDrafts[key] = left
        else {
            shownDrafts -= key
            sentDrafts.remove(key)
        }
    }

    fun draftSentTo(key: String, chatId: String) {
        if (key in shownDrafts) sentDrafts[key] = chatId
    }

    private suspend fun retireWorkspace(scope: String? = null) {
        val previous = connection
        dictations.clear()
        visualDraft = null
        // A sign-out that fails leaves the same pages open, still writing theirs.
        if (scope != null) draftScope = scope
        chatDrafts.values.forEach { files.discard(it.attachments) }
        chatDrafts.clear()
        receipts.clear()
        deletedChatDrafts.clear()
        sentDrafts.clear()

        previous?.transcriptions?.cancelAll()
        previous?.closeStreams()
    }

    val notifications = NotificationPreferences(application)

    override fun onCleared() {
        dictations.clear()
        visualDraft = null
        Analytics.flushAsync()
        connection?.closeStreams()
        accountConnection?.closeStreams()
    }

    private val preferences = Preferences(application)
    val theme = preferences.theme
    val telemetryEnabled = preferences.telemetryEnabled
    val analyticsEnabled = preferences.analyticsEnabled

    private suspend fun configureAnalytics(
        origin: okhttp3.HttpUrl,
        options: PostHogOptions?,
        http: okhttp3.OkHttpClient,
    ) {
        if (options?.apiKey?.isNotBlank() != true) {
            Analytics.close()
            return
        }
        Analytics.setEnabled(preferences.analyticsEnabled.first(), recordChange = false)
        Analytics.configure(origin, options, http)
    }

    fun setTelemetryEnabled(enabled: Boolean) {
        viewModelScope.launch {
            try {
                preferences.setTelemetryEnabled(enabled)
                Analytics.track("performance_diagnostics_toggled", mapOf("enabled" to enabled))
            } catch (e: Exception) {
                report(e)
            }
        }
    }

    fun setAnalyticsEnabled(enabled: Boolean) {
        Analytics.setEnabled(enabled, recordChange = true)
        viewModelScope.launch {
            try {
                preferences.setAnalyticsEnabled(enabled)
            } catch (e: Exception) {
                report(e)
            }
        }
    }

    internal suspend fun uploadPerformance(report: String) {
        val current = state.value
        val account = accountConnection ?: return
        if (!current.session.authenticated || current.signingOut) return
        account.request(
            "POST",
            "/account/telemetry/performance",
            wireJson.parseToJsonElement(report),
        )
    }

    fun setTheme(value: String) {
        viewModelScope.launch {
            try {
                preferences.setTheme(value)
                Analytics.track("theme_changed", mapOf("theme" to value))
            } catch (e: Exception) {
                report(e)
            }
        }
    }

    private val mutable = MutableStateFlow(Workspace())
    val state = mutable.asStateFlow()
    // Null means there is no in-process tracking yet. McpSignIn(null) means it has settled.
    internal val mcpSignIn = MutableStateFlow<McpSignIn?>(null)
    internal val mcpSignInLock = Mutex()
    private val mcpReadSequence = AtomicLong()
    private val mcpReadLock = Any()
    private var lastMcpRead = 0L
    private var mcpHistory: McpListHistory? = null

    private class McpListHistory(val target: CairnApi) {
        var listed: Set<String> = emptySet()
        val removed = mutableMapOf<String, Long>()
        var version = 0L

        fun remove(id: String) {
            removed[id] = ++version
        }
    }

    private val agentReads = LatestRead()
    private val projectReads = LatestRead()
    private val skillReads = LatestRead()
    private var recovery: kotlinx.coroutines.Job? = null
    private var connection: CairnApi? = null
        set(value) {
            if (field !== value) {
                recovery?.cancel()
                recovery = null
                mutable.update { it.copy(connectionLost = false) }
            }
            field = value
        }

    private var routeCollection: kotlinx.coroutines.Job? = null
    private var lastTrackedTransportRoute: String? = null
    private var accountConnection: CairnApi? = null
    private var emailChallenge: String? = null
    val api: CairnApi
        get() = checkNotNull(connection) { "Choisissez une installation." }

    init {
        viewModelScope.launch(Dispatchers.IO) {
            // Retire private offline snapshots from older installations.
            application.noBackupFilesDir.resolve("reply-workspaces-v1").deleteRecursively()
        }
        perform {
            val origin = beaconOrigin
            if (origin.isNotBlank()) connect(origin)
            else notify("Beacon n’est pas configuré dans cette version de l’application.")
        }
    }

    fun clearNotice() {
        mutable.update { it.copy(notice = null) }
    }

    fun notify(message: String) {
        mutable.update { it.copy(notice = message) }
    }

    // Called with mcpReadLock held.
    private fun mcpListHistory(target: CairnApi): McpListHistory =
        mcpHistory?.takeIf { it.target === target }
            ?: McpListHistory(target).also { mcpHistory = it }

    internal fun captureMcpRemovals(target: CairnApi): (String) -> Boolean {
        val (history, started) =
            synchronized(mcpReadLock) {
                val current = mcpListHistory(target)
                current to current.version
            }
        return { id ->
            synchronized(mcpReadLock) {
                mcpHistory === history && (history.removed[id] ?: 0L) > started
            }
        }
    }

    internal fun forgetDeletedMcp(target: CairnApi, id: String) {
        synchronized(mcpReadLock) {
            if (connection !== target) return
            val history = mcpListHistory(target)
            history.listed = history.listed - id
            history.remove(id)
            lastMcpRead = mcpReadSequence.incrementAndGet()
            mutable.update { state -> state.copy(mcps = state.mcps.filterNot { it.id == id }) }
        }
    }

    internal fun rememberMcpView(target: CairnApi, view: Mcp, allowInsert: Boolean = false) {
        synchronized(mcpReadLock) {
            if (connection !== target || !state.value.isOwner || !state.value.session.authenticated)
                return
            val updated = mutable.updateAndGet { workspace ->
                if (connection !== target || !workspace.isOwner || !workspace.session.authenticated)
                    return@updateAndGet workspace
                val previous = workspace.mcps.find { it.id == view.id }
                val mcps =
                    when {
                        previous == null && allowInsert -> workspace.mcps + view
                        previous == null -> return@updateAndGet workspace
                        previous.revision < view.revision ||
                            (previous.revision == view.revision &&
                                (previous.checkedAt ?: 0) <= (view.checkedAt ?: 0)) ->
                            workspace.mcps.map { if (it.id == view.id) view else it }
                        else -> return@updateAndGet workspace
                    }
                workspace.copy(mcps = mcps)
            }
            if (updated.mcps.any { it === view }) lastMcpRead = mcpReadSequence.incrementAndGet()
        }
    }

    internal fun fenceMcpRefresh() {
        synchronized(mcpReadLock) {
            lastMcpRead = mcpReadSequence.incrementAndGet()
        }
    }

    fun clearMessage() {
        mutable.update { it.copy(error = null, notice = null) }
    }

    fun report(error: Throwable) {
        if (error is CancellationException) throw error
        if (error is ApiException && error.status == 401 && state.value.session.authenticated) {
            val expiredConnection = connection
            closePasskeyOffer()
            mutable.update {
                Workspace(
                    ready = true,
                    origin = it.origin,
                    error = "Session expirée. Reconnectez-vous.",
                )
            }
            viewModelScope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) {
                transitionScope(forgetSession = true, scheduleNotifications = false)
                if (connection === expiredConnection) connection = null
            }
        } else if (isConnectionFailure(error) && state.value.installation != null) {
            connectionLost()
        } else {
            mutable.update { it.copy(error = error.message ?: "Connexion impossible. Réessayez.") }
            val source = connection
            // A refusal may come from agent access the owner just removed: show what remains.
            if (error is ApiException && error.status == 403 && source != null)
                viewModelScope.launch { refreshUsableAgents() }
            if (error is ApiException && error.status in setOf(403, 404) && source != null) {
                viewModelScope.launch {
                    state.first { !it.busy }
                    if (connection !== source || !state.value.session.authenticated) return@launch
                    val previous = state.value.installation
                    try {
                        refreshInstallations()
                        val current = state.value.installation
                        if (current?.id != previous?.id || current?.role != previous?.role) {
                            mutable.update {
                                it.copy(
                                    error = null,
                                    notice = "Votre accès à cette installation a changé.",
                                )
                            }
                        }
                    } catch (refreshError: Exception) {
                        if (refreshError is CancellationException) throw refreshError
                        if (refreshError is ApiException && refreshError.status == 401)
                            report(refreshError)
                    }
                }
            }
        }
    }

    /**
     * Clears transient installation state on every transition. Storage survives only an unchanged
     * notification scope and CSRF; a null scope leaves the saved notification scope alone. Callers
     * keep the old API available until suspending cleanup finishes, then publish their destination
     * screen and replace or remove the connection without suspension.
     */
    private suspend fun transitionScope(
        notificationScope: String? = null,
        csrf: String? = null,
        clearStorage: Boolean = true,
        forgetSession: Boolean = false,
        scheduleNotifications: Boolean? = null,
    ) {
        val previous = connection
        val account = accountConnection
        routeCollection?.cancel()
        routeCollection = null
        clearReads()
        retireWorkspace(notificationScope)
        if (mcpSignIn.value != null) mcpSignIn.value = McpSignIn(null)

        if (forgetSession) {
            lastTrackedTransportRoute = null
            Analytics.setContext(installationRole = "none", transportRoute = "none")
            Analytics.reset()
            previous?.clearSession()
            account?.clearSession()
            withContext(Dispatchers.IO) { ruleDrafts.clear() }
            clearShortcuts(getApplication())
            FollowService.stop(getApplication())
            cancelQuestionReplies(getApplication())
            NotificationManagerCompat.from(getApplication()).cancelAll()
        }

        if (scheduleNotifications != null) schedule(getApplication(), scheduleNotifications)

        val sessionChanged = csrf != null && connection != null && connection?.csrf != csrf
        val scopeChanged = notificationScope?.let { notifications.selectScope(it) } ?: false
        if (clearStorage || scopeChanged || sessionChanged) {
            historyCache.clear()
            files.clear()
        }
    }

    /**
     * Fil items read on this device, by the end of the agent's work that was read, until the
     * server's lists catch up. Keeping the finish time lets a later turn show as unread again.
     */
    val localReads = androidx.compose.runtime.mutableStateMapOf<String, Long>()
    private var readsGeneration = 0

    private fun clearReads() {
        readsGeneration++
        localReads.clear()
    }

    fun snooze(chatId: String, finishedAt: Long, until: Long, trigger: SnoozeTrigger? = null) =
        updateSnooze(chatId, until) {
            if (trigger == null) ConversationSnoozeAction.A(finishedAt, until)
            else ConversationSnoozeAction.C(finishedAt, trigger, until)
        }

    fun restoreSnooze(chatId: String, finishedAt: Long, until: Long, trigger: SnoozeTrigger?) =
        updateSnooze(chatId) {
            ConversationSnoozeAction.B(finishedAt = finishedAt, until = until, trigger = trigger)
        }

    private fun updateSnooze(
        chatId: String,
        deadline: Long? = null,
        action: () -> ConversationSnoozeAction,
    ) {
        val target = connection ?: return
        val generation = readsGeneration
        viewModelScope.launch {
            try {
                val change = action()
                val saved =
                    target.snoozeChat(SetConversationSnoozeInput(action = change, chatId = chatId))
                if (generation != readsGeneration || connection !== target) return@launch
                if (change is ConversationSnoozeAction.B) {
                    if (saved.snoozedUntil != null) {
                        notify("Le report a changé. Vérifiez sa nouvelle échéance.")
                        return@launch
                    }
                    localReads.remove("chat:$chatId")
                    Analytics.track("conversation_unsnoozed")
                } else if (saved.snoozedUntil != deadline) {
                    notify("La conversation a changé. Reportez sa dernière activité.")
                } else {
                    Analytics.track("conversation_snoozed")
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (generation == readsGeneration && connection === target) report(e)
            }
        }
    }

    private fun readMark(
        key: String,
        at: Long,
        snoozedUntil: Long?,
        snoozeTrigger: SnoozeTrigger?,
    ) =
        ReadMark(
            target = ReadTarget.A(chatId = key.removePrefix("chat:")),
            finishedAt = at,
            snoozedUntil = snoozedUntil,
            snoozeTrigger = snoozeTrigger,
        )

    /** Marks the observed conversation activity as read on every device. */
    fun markRead(
        items: List<Pair<String, Long>>,
        snoozedUntil: Long? = null,
        snoozeTrigger: SnoozeTrigger? = null,
    ) {
        val target = connection ?: return
        if (!state.value.session.authenticated || state.value.signingOut) return
        val unread =
            if (snoozedUntil != null) items
            else items.filter { (key, at) -> (localReads[key] ?: Long.MIN_VALUE) < at }
        if (unread.isEmpty()) return
        val generation = readsGeneration
        viewModelScope.launch {
            for (batch in unread.chunked(200)) {
                if (generation != readsGeneration || connection !== target) return@launch
                val previous = batch.map { (key, _) -> key to localReads[key] }
                batch.forEach { (key, at) -> localReads[key] = maxOf(localReads[key] ?: 0, at) }
                try {
                    target.markRead(
                        MarkReadInput(
                            batch.map { (key, at) ->
                                readMark(key, at, snoozedUntil, snoozeTrigger)
                            }
                        )
                    )
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (generation != readsGeneration || connection !== target) return@launch
                    previous.forEachIndexed { index, (key, at) ->
                        if (localReads[key] == batch[index].second) {
                            if (at == null) localReads.remove(key) else localReads[key] = at
                        }
                    }
                    report(e)
                    return@launch
                }
            }
        }
    }

    private fun analyticsTransportRoute(workspace: Workspace = state.value): String =
        when {
            !workspace.session.authenticated || workspace.installation == null -> "none"
            !workspace.installation.online || workspace.connectionLost -> "offline"
            workspace.transportRoute == "direct" -> "direct"
            else -> "relay"
        }

    private fun updateAnalyticsTransportContext(workspace: Workspace = state.value) {
        val route = analyticsTransportRoute(workspace)
        Analytics.setContext(
            installationRole =
                if (workspace.session.authenticated) workspace.installation?.role?.value ?: "none"
                else "none",
            transportRoute = route,
        )
        val previous = lastTrackedTransportRoute
        if (previous != null && previous != "none" && route != "none" && route != previous) {
            Analytics.track(
                "transport_route_changed",
                mapOf(
                    "route" to route,
                    "previous_route" to previous,
                    "connection_lost" to workspace.connectionLost,
                    "installation_online" to workspace.installation?.online,
                ),
            )
        }
        lastTrackedTransportRoute = if (route == "none") null else route
    }

    /**
     * Shows the connection as lost instead of an error, and probes the installation with growing
     * delays. The first answer clears the notice and reloads the workspace.
     */
    private fun connectionLost() {
        val target = connection ?: return
        mutable.update { it.copy(connectionLost = true) }
        updateAnalyticsTransportContext()
        if (recovery?.isActive == true) return
        recovery = viewModelScope.launch {
            var wait = 1_000L
            var failure: Exception? = null
            while (true) {
                delay(wait)
                if (connection !== target || !state.value.session.authenticated) return@launch
                try {
                    target.getInstallationOverview(GetInstallationOverviewInput())
                    break
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    if (!isConnectionFailure(e)) {
                        failure = e
                        break
                    }
                }
                wait = (wait * 2).coerceAtMost(10_000L)
            }

            if (connection !== target || !state.value.session.authenticated) return@launch
            mutable.update { it.copy(connectionLost = false) }
            updateAnalyticsTransportContext()
            if (failure != null) {
                recovery = null
                report(failure)
                return@launch
            }

            // A successful probe must still reload after any user action finishes.
            state.first { !it.busy }
            if (connection !== target || !state.value.session.authenticated) return@launch
            recovery = null
            perform(userAction = false) {
                refresh()
                if (connection === target) {
                    mutable.update { it.copy(connectionLost = false) }
                    updateAnalyticsTransportContext()
                }
            }
        }
    }

    fun perform(block: suspend CairnViewModel.() -> Unit) =
        perform(userAction = true, block = block)

    private fun perform(userAction: Boolean, block: suspend CairnViewModel.() -> Unit) {
        if (mutable.value.busy) return
        mutable.update { it.copy(busy = true, error = if (userAction) null else it.error) }
        viewModelScope.launch {
            try {
                block()
            } catch (e: Exception) {
                report(e)
                // The connection notice is quiet; still tell the user this action did not happen.
                if (userAction && state.value.connectionLost && isConnectionFailure(e))
                    notify("Connexion impossible. Réessayez.")
            } finally {
                mutable.update { it.copy(busy = false, ready = true) }
            }
        }
    }

    // The shipped app supplies only BuildConfig.BEACON_SERVICE_ORIGIN. Tests inject an HTTP
    // fixture.
    internal suspend fun connect(input: String) {
        val origin = serverOrigin(input, BuildConfig.DEBUG)
        val next = withContext(Dispatchers.IO) { createApi(origin, null) }
        val wasBusy = state.value.busy
        retireWorkspace()
        accountConnection?.closeStreams()
        accountConnection = next
        emailChallenge = null

        mutable.update {
            if (connection != null && it.origin == origin.toString() && it.session.authenticated)
                it.copy(busy = true)
            else Workspace(busy = true, origin = origin.toString())
        }

        try {
            Analytics.setEnabled(preferences.analyticsEnabled.first(), recordChange = false)
            val session =
                try {
                    next.get<Session>("/account/session")
                } catch (error: IOException) {
                    if (error is ApiException && error.status == 401) {
                        next.clearSession()
                        Session()
                    } else if (next.hasSession && (error !is ApiException || error.status >= 500)) {
                        mutable.update {
                            it.copy(
                                restoringSession = true,
                                error =
                                    "Beacon est injoignable. Réessayez lorsque le réseau est disponible.",
                            )
                        }
                        return
                    } else throw error
                }
            next.csrf = session.csrf.orEmpty()
            configureAnalytics(next.origin, session.posthog, next.http)
            if (session.authenticated) openAccount(session)
            else {
                transitionScope(forgetSession = true, scheduleNotifications = false)
                connection = null
                mutable.update {
                    Workspace(busy = true, origin = origin.toString(), session = session)
                }
            }
        } finally {
            mutable.update { it.copy(ready = true, busy = wasBusy) }
        }
    }

    suspend fun retrySession() {
        connect(state.value.origin)
    }

    private var signInJob: kotlinx.coroutines.Job? = null
    private var passkeysAvailable = false

    suspend fun accountOptions(): AccountOptions {
        val account = checkNotNull(accountConnection)
        val options = account.get<AccountOptions>("/account/options")
        configureAnalytics(account.origin, options.posthog, account.http)
        passkeysAvailable = options.passkeys && Build.VERSION.SDK_INT >= 28
        return options
    }

    suspend fun accountMethods(): List<AccountSignInMethod> =
        checkNotNull(accountConnection).listAccountMethods().methods

    suspend fun signIn(provider: AccountProvider, credentials: CairnCredentials) {
        val job = kotlinx.coroutines.currentCoroutineContext()[kotlinx.coroutines.Job]
        signInJob = job
        val wasAuthenticated = state.value.session.authenticated
        mutable.update { it.copy(signInProvider = provider) }
        val method =
            when (provider) {
                AccountProvider.Google -> "google"
                AccountProvider.GitHub -> "github"
                AccountProvider.Passkey -> "passkey"
            }
        Analytics.track("sign_in_started", mapOf("method" to method))
        try {
            val signIn = CairnAccountSignIn(checkNotNull(accountConnection), credentials)
            val session =
                when (provider) {
                    AccountProvider.Google -> signIn.google()
                    AccountProvider.GitHub -> signIn.github()
                    AccountProvider.Passkey -> signIn.passkey()
                }
            // The session is open from here on: leaving the wait no longer undoes it.
            if (signInJob === job) signInJob = null
            // Linking a provider from the account page is not how the person signed in.
            if (!wasAuthenticated) rememberSignIn(session, provider)
            openAccount(session)
        } finally {
            if (signInJob === job) signInJob = null
            mutable.update { it.copy(signInProvider = null) }
        }
    }

    fun cancelSignIn() = leaveSignIn {}

    /** Starts over a sign-in left in the browser: its page opens only once. */
    fun restartSignIn(provider: AccountProvider, credentials: CairnCredentials) = leaveSignIn {
        perform { signIn(provider, credentials) }
    }

    private fun leaveSignIn(next: () -> Unit) {
        val waiting = signInJob ?: return
        val provider = state.value.signInProvider
        viewModelScope.launch {
            waiting.cancelAndJoin()
            // The answer may have been accepted while the person was leaving: use that session,
            // since the server would take another attempt for linking a second provider.
            val accepted =
                !state.value.session.authenticated && accountConnection?.hasSession == true
            if (accepted)
                perform {
                    retrySession()
                    rememberSignIn(state.value.session, provider)
                }
            else next()
        }
    }

    /** Who signed in last on this device, to offer the same way back in. */
    suspend fun lastSignIn(): LastSignIn? = preferences.lastSignIn(state.value.origin)

    suspend fun forgetLastSignIn() = preferences.setLastSignIn(state.value.origin, null)

    private suspend fun rememberSignIn(session: Session, provider: AccountProvider?) {
        val email = session.account?.email ?: return
        preferences.setLastSignIn(state.value.origin, LastSignIn(email, provider))
    }

    private val mutablePasskeyOffer = MutableStateFlow<String?>(null)

    /** The account that just signed in with a code and could use a passkey next time. */
    val passkeyOffer = mutablePasskeyOffer.asStateFlow()

    suspend fun declinePasskey() {
        val account = passkeyOffer.value ?: return
        preferences.declinePasskey(state.value.origin, account)
        // A failed attempt was told on that page.
        clearNotice()
        closePasskeyOffer()
    }

    fun closePasskeyOffer() {
        mutablePasskeyOffer.value = null
    }

    /** A convenience: whatever goes wrong here leaves the sign-in as it is. */
    private suspend fun offerPasskey(account: String) {
        mutablePasskeyOffer.value = null
        if (!passkeysAvailable || preferences.passkeyDeclined(state.value.origin, account)) return
        val methods =
            try {
                accountMethods()
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                return
            }
        if (methods.none { it.kind == "passkey" }) mutablePasskeyOffer.value = account
    }

    suspend fun createAccountPasskey(label: String, credentials: CairnCredentials) =
        CairnAccountSignIn(checkNotNull(accountConnection), credentials).createPasskey(label)

    suspend fun confirmAccountPasskey(credentials: CairnCredentials) = confirmAccountIdentity {
        CairnAccountSignIn(it, credentials).confirmPasskey()
    }

    suspend fun previewMcpConsent(url: String): Pair<Map<String, String>, ConsentPreview> {
        val account = checkNotNull(accountConnection)
        val parameters = authorizationParameters(url, account.origin)
        val preview =
            account.send<ConsentPreview>(
                "POST",
                "/mcp/oauth/preview",
                wireJson.encodeToJsonElement(parameters),
            )
        return parameters to preview
    }

    suspend fun recordMcpConsent(
        parameters: Map<String, String>,
        approved: Boolean,
        installationId: String,
    ): ConsentResult =
        checkNotNull(accountConnection)
            .send(
                "POST",
                "/mcp/oauth/consent",
                buildJsonObject {
                    put("parameters", wireJson.encodeToJsonElement(parameters))
                    put("approved", approved)
                    put("installationId", installationId)
                },
            )

    suspend fun accountConfirmationCode(): EmailChallenge =
        checkNotNull(accountConnection)
            .send(
                "POST",
                "/account/email-code",
                body("email" to checkNotNull(state.value.session.account).email),
            )

    suspend fun confirmAccountEmail(challenge: String, code: String) =
        confirmAccountIdentity { account ->
            account.request(
                "POST",
                "/account/reauth/email",
                body("challenge" to challenge, "code" to code.trim()),
            )
        }

    private suspend fun confirmAccountIdentity(prove: suspend (CairnApi) -> Unit) {
        val account = checkNotNull(accountConnection)
        try {
            prove(account)
        } catch (error: ApiException) {
            if (error.status != 401) throw error

            // Beacon uses 401 both for rejected proofs and for missing sessions.
            val expired =
                try {
                    !account.get<Session>("/account/session").authenticated
                } catch (probe: ApiException) {
                    probe.status == 401
                } catch (_: IOException) {
                    false
                }
            if (expired) throw error
            throw IllegalArgumentException(error.message, error)
        }
    }

    suspend fun removeAccountMethod(id: String) {
        checkNotNull(accountConnection).request("POST", "/account/methods/remove", body("id" to id))
    }

    suspend fun setNativeNotifications(enabled: Boolean) {
        val registrar = NativeDeviceRegistrar(getApplication(), vault, beaconOrigin)
        if (enabled) registrar.enable() else registrar.disable()
        Analytics.track("notifications_toggled", mapOf("enabled" to enabled))
    }

    suspend fun openNotification(cacheScope: String, accountId: String): Boolean {
        val current = state.value
        if (
            !current.session.authenticated ||
                (accountId.isNotBlank() && current.session.account?.id != accountId)
        )
            return false
        val installationId = cacheScope.removePrefix(current.origin)
        if (cacheScope != current.origin + installationId || installationId.isBlank()) return false
        refreshInstallations()
        val installation =
            state.value.session.installations.find { it.id == installationId } ?: return false
        selectInstallation(installation.id)
        return true
    }

    suspend fun requestEmailCode(email: String) {
        val target = checkNotNull(accountConnection) { "Beacon n’est pas configuré." }
        val normalizedEmail = email.trim().lowercase(java.util.Locale.ROOT)
        Analytics.track("sign_in_started", mapOf("method" to "email"))
        val request =
            target.send<EmailChallenge>(
                "POST",
                "/account/email-code",
                body("email" to normalizedEmail),
            )
        emailChallenge = request.challenge
        mutable.update { it.copy(emailForCode = normalizedEmail) }
    }

    fun changeEmail() {
        emailChallenge = null
        mutable.update { it.copy(emailForCode = null, error = null) }
    }

    suspend fun verifyEmailCode(code: String) {
        val target = checkNotNull(accountConnection)
        val challenge = checkNotNull(emailChallenge) { "Demandez un nouveau code par e-mail." }
        val session =
            target.send<Session>(
                "POST",
                "/account/verify",
                body("challenge" to challenge, "code" to code.trim()),
            )
        rememberSignIn(session, null)
        session.account?.let { offerPasskey(it.id) }
        openAccount(session)
    }

    private suspend fun openAccount(session: Session) {
        require(session.authenticated && session.account != null && !session.csrf.isNullOrBlank()) {
            "La session du compte Cairn est invalide. Reconnectez-vous."
        }
        val account = checkNotNull(accountConnection)
        account.csrf = session.csrf.orEmpty()
        configureAnalytics(account.origin, session.posthog, account.http)
        Analytics.identify(session.account.id, session.account.email)
        emailChallenge = null
        val saved = preferences.lastInstallation(state.value.origin, session.account.id)
        val installation =
            session.installations.find { it.id == saved } ?: session.installations.firstOrNull()
        if (installation != null) openInstallation(session, installation)
        else {
            transitionScope(
                notificationScope = "",
                scheduleNotifications = notifications.enabled.first(),
            )
            clearShortcuts(getApplication())
            lastTrackedTransportRoute = null
            Analytics.setContext(installationRole = "none", transportRoute = "none")
            connection = null
            mutable.update {
                Workspace(ready = true, busy = it.busy, origin = it.origin, session = session)
            }
        }
    }

    suspend fun selectInstallation(id: String) {
        val current = state.value
        val installation = current.session.installations.first { it.id == id }
        if (current.installation == installation) return
        Analytics.track(
            "installation_switched",
            mapOf("role" to installation.role.value, "online" to installation.online),
        )
        openInstallation(current.session, installation)
    }

    private suspend fun openInstallation(session: Session, installation: Installation) {
        val current = state.value
        val account = checkNotNull(accountConnection)
        mutable.update { it.copy(busy = true) }

        try {
            val accountId = checkNotNull(session.account).id
            val scope = "${current.origin}:$accountId:${installation.id}:${installation.role.value}"
            transitionScope(notificationScope = scope, csrf = session.csrf, clearStorage = false)

            preferences.selectInstallation(current.origin, accountId, installation.id)
            val next =
                withContext(Dispatchers.IO) {
                    ruleDrafts.sweep()
                    createApi(account.origin, installation.id).also { it.csrf = account.csrf }
                }
            connection = next
            lastTrackedTransportRoute = null
            mutable.update {
                Workspace(
                    ready = true,
                    origin = current.origin,
                    session = session,
                    installation = installation,
                    busy = true,
                )
            }
            updateAnalyticsTransportContext()
            routeCollection = viewModelScope.launch {
                launch {
                    next.transport.route.collect { route ->
                        if (connection === next) {
                            mutable.update { it.copy(transportRoute = route) }
                            updateAnalyticsTransportContext()
                        }
                    }
                }
                launch {
                    next.transport.protocolError.collect { error ->
                        if (connection === next) mutable.update { it.copy(protocolError = error) }
                    }
                }
            }

            if (installation.online) {
                refresh()
                if (connection === next) next.startDirect(getApplication())
            }
            schedule(getApplication(), notifications.enabled.first())
        } finally {
            mutable.update { it.copy(busy = current.busy) }
        }
    }

    suspend fun setInstallationSubdomain(id: String, slug: String) {
        val selectedConnection = api
        val account = checkNotNull(accountConnection)
        check(selectedConnection.installationId == id && state.value.isOwner)
        // Beacon remains available even when the installation protocol needs an update.
        try {
            account.request("PUT", "/installations/${segment(id)}/subdomain", body("slug" to slug))
        } catch (e: ApiException) {
            if (connection !== selectedConnection || accountConnection !== account) return
            if (e.status != 401) throw e
            report(e)
            return
        }

        if (connection !== selectedConnection || accountConnection !== account) return
        mutable.update { current ->
            val selected = current.installation ?: return@update current
            if (selected.id != id || !current.isOwner) return@update current
            val updated = selected.copy(slug = slug)
            val installations =
                current.session.installations.map { if (it.id == id) updated else it }
            current.copy(
                installation = updated,
                session = current.session.copy(installations = installations),
            )
        }
    }

    suspend fun refreshInstallations() {
        val account = accountConnection ?: return
        if (!state.value.session.authenticated) return
        val currentConnection = connection
        val wasBusy = state.value.busy
        val previous = state.value.installation
        val installations = account.get<List<Installation>>("/installations")
        if (
            accountConnection !== account ||
                connection !== currentConnection ||
                state.value.busy != wasBusy ||
                // A successful address change supersedes a poll already in flight.
                state.value.installation?.slug != previous?.slug ||
                !state.value.session.authenticated
        )
            return
        val selected = installations.find { it.id == previous?.id }
        mutable.update { it.copy(session = it.session.copy(installations = installations)) }

        when {
            // Clear a previous refresh error without dropping a pending sign-in or access notice.
            previous == null && installations.isEmpty() -> mutable.update { it.copy(error = null) }
            selected == null || selected.role != previous?.role -> openAccount(state.value.session)
            else -> {
                mutable.update { it.copy(installation = selected) }
                updateAnalyticsTransportContext()
                if (selected.online && !previous.online) {
                    refresh()
                    if (connection === currentConnection) connection?.startDirect(getApplication())
                }
                if (!selected.online) connection?.closeStreams()
            }
        }
    }

    suspend fun logout() {
        emailChallenge = null
        mutable.update { it.copy(signingOut = true) }
        // Before the notifications are cleared: neither may add one while the session closes.
        FollowService.stop(getApplication())
        cancelQuestionReplies(getApplication())
        NotificationManagerCompat.from(getApplication()).cancelAll()
        transitionScope(scheduleNotifications = false)
        try {
            try {
                NativeDeviceRegistrar(getApplication(), vault, beaconOrigin).disable()
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                notifications.setEnabled(false)
            }
            checkNotNull(accountConnection).request("POST", "/account/logout")
        } finally {
            withContext(kotlinx.coroutines.NonCancellable) {
                try {
                    kotlinx.coroutines.withTimeout(5000) {
                        AndroidCairnCredentials(getApplication()).clear()
                    }
                } catch (_: Exception) {
                    /* Local logout wins over unavailable credential providers. */
                }
                transitionScope(clearStorage = false, forgetSession = true)
                Analytics.setContext(installationRole = "none", transportRoute = "none")
                Analytics.reset()
                connection = null
                mutable.update { Workspace(ready = true, origin = it.origin, busy = it.busy) }
                comparisonReceipts.clear()
            }
        }
    }

    private fun applyMcpList(
        target: CairnApi,
        owner: Boolean,
        request: Long,
        items: List<Mcp>,
    ): Boolean =
        synchronized(mcpReadLock) {
            val current = state.value
            if (
                connection !== target ||
                    !current.session.authenticated ||
                    current.isOwner != owner ||
                    request <= lastMcpRead
            )
                return@synchronized false
            lastMcpRead = request
            if (owner) {
                // A create response does not itself make its ID part of a listed snapshot.
                val history = mcpListHistory(target)
                val currentIds = items.map { it.id }.toSet()
                (history.listed - currentIds).forEach(history::remove)
                history.listed = currentIds
            }
            val updated = mutable.updateAndGet {
                if (connection === target && it.session.authenticated && it.isOwner == owner)
                    it.copy(mcps = items)
                else it
            }
            connection === target && updated.session.authenticated && updated.isOwner == owner
        }

    /** Returns whether the list read was still current enough to apply. */
    internal suspend fun refreshMcps(): Boolean {
        val target = api
        val owner = state.value.isOwner
        val request = mcpReadSequence.incrementAndGet()
        val items = if (owner) target.listMcps(ListMcpsInput()).mcps else emptyList()
        return applyMcpList(target, owner, request, items)
    }

    /** Shows the answer of a list [request] while [target] is still the signed-in installation. */
    private fun LatestRead.show(
        target: CairnApi,
        request: Long,
        change: (Workspace) -> Workspace,
    ) {
        fun current(workspace: Workspace) = connection === target && workspace.session.authenticated

        show(request, { current(state.value) }) {
            mutable.update { if (current(it)) change(it) else it }
        }
    }

    private fun applyAgentList(target: CairnApi, request: Long, agents: List<Agent>) =
        agentReads.show(target, request) { it.copy(agents = agents, agentsLoaded = true) }

    private fun applyProjectList(target: CairnApi, request: Long, projects: List<Project>) =
        projectReads.show(target, request) { it.copy(projects = projects, projectsLoaded = true) }

    private fun applySkillList(target: CairnApi, request: Long, skills: List<Skill>) =
        skillReads.show(target, request) { it.copy(skills = skills, skillsLoaded = true) }

    internal suspend fun refreshAgentList() {
        val target = api
        val request = agentReads.start()
        val agents = target.listAgents(build.cairn.contracts.ListAgentsInput()).agents
        applyAgentList(target, request, agents)
    }

    internal suspend fun refreshProjects() {
        val target = api
        val request = projectReads.start()
        applyProjectList(target, request, target.listProjects(ListProjectsInput()).projects)
    }

    suspend fun refresh() = coroutineScope {
        val target = api
        val owner = state.value.isOwner
        val agentRequest = agentReads.start()
        val agents = async { target.listAgents(build.cairn.contracts.ListAgentsInput()).agents }
        val projectRequest = projectReads.start()
        val projects = async { target.listProjects(ListProjectsInput()).projects }
        val skillRequest = skillReads.start()
        val skills = async { target.listSkills(ListSkillsInput()) }
        val mcpRequest = mcpReadSequence.incrementAndGet()
        val mcps = async {
            if (owner) target.listMcps(ListMcpsInput()).mcps else emptyList()
        }
        val usable = async {
            if (owner) null
            else target.listUsableAgents(build.cairn.contracts.ListAgentsInput()).agentIds
        }
        val catalogs = codingAgents.associate { agent ->
            agent.provider to
                async {
                    try {
                        target
                            .listModels(ListModelsInput(provider = agent.provider))
                            .withCachedInventory(state.value.cachedModelCatalog(agent.provider))
                    } catch (e: Exception) {
                        if (e is CancellationException || (e is ApiException && e.status == 401))
                            throw e
                        state.value
                            .cachedModelCatalog(agent.provider)
                            .copy(
                                stale = true,
                                error = "Catalogue temporairement indisponible.",
                            )
                    }
                }
        }
        val updated =
            Workspace(
                agents = agents.await(),
                projects = projects.await(),
                skills = skills.await(),
                mcps = mcps.await(),
                usableAgents = usable.await(),
                modelCatalogs = catalogs.mapValues { (_, catalog) -> catalog.await() },
            )
        if (connection === target && state.value.session.authenticated) {
            applyAgentList(target, agentRequest, updated.agents)
            applyProjectList(target, projectRequest, updated.projects)
            applySkillList(target, skillRequest, updated.skills)
            mutable.update {
                it.copy(
                    usableAgents = updated.usableAgents,
                    modelCatalogs = updated.modelCatalogs,
                )
            }
            applyMcpList(target, owner, mcpRequest, updated.mcps)
        }
    }

    /** A member's usable agents change whenever the owner gives or removes access (ADR-0075). */
    suspend fun refreshUsableAgents() {
        val target = connection ?: return
        if (state.value.isOwner || !state.value.session.authenticated) return
        val usable =
            try {
                target.listUsableAgents(build.cairn.contracts.ListAgentsInput()).agentIds
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // The last known list stays; the server still decides.
                return
            }
        if (connection === target && state.value.session.authenticated)
            mutable.update { it.copy(usableAgents = usable) }
    }

    /** The installation's members, which the Beacon lists to its owner only. */
    suspend fun installationSharing(): InstallationSharing {
        val installation = checkNotNull(state.value.installation) { "Aucune installation ouverte." }
        return api.get<InstallationSharing>("/installations/${segment(installation.id)}/sharing")
    }

    suspend fun refreshSkills() {
        val target = api
        val request = skillReads.start()
        applySkillList(target, request, target.listSkills(ListSkillsInput()))
    }

    suspend fun refreshAgentPortraits() {
        val target = api
        val before = state.value.agents.associate { it.id to it.avatar }
        val portraits =
            target.listAgents(build.cairn.contracts.ListAgentsInput()).agents.associateBy { it.id }
        if (connection === target && state.value.session.authenticated)
            mutable.update { current ->
                current.copy(
                    agents =
                        current.agents.map {
                            if (it.avatar == before[it.id])
                                it.copy(avatar = portraits[it.id]?.avatar)
                            else it
                        }
                )
            }
    }

    suspend fun refreshModels(provider: String, availabilityOnly: Boolean = false): ModelCatalog? {
        codingAgent(provider)
        val target = api
        return try {
            val input = ListModelsInput(provider = provider)
            val fresh =
                if (availabilityOnly) target.listModelAvailability(input)
                else target.listModels(input)
            // A request started before sign-out or a server change must not restore old data.
            if (connection !== target || !state.value.session.authenticated) return null
            if (availabilityOnly) return fresh
            val catalog = fresh.withCachedInventory(state.value.cachedModelCatalog(provider))
            mutable.update { it.copy(modelCatalogs = it.modelCatalogs + (provider to catalog)) }
            // The picker can display cached rows. Search needs to know which rows
            // the installation actually returned, including partial inventories.
            fresh
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (connection !== target || !state.value.session.authenticated) return null
            if (e is ApiException && e.status == 401) {
                report(e)
                return null
            }
            if (availabilityOnly) return null
            mutable.update {
                val cached = it.cachedModelCatalog(provider)
                val unavailable =
                    cached.copy(
                        stale = true,
                        error = "Catalogue temporairement indisponible. Réessayez.",
                    )
                it.copy(modelCatalogs = it.modelCatalogs + (provider to unavailable))
            }
            null
        }
    }
}

@Serializable
data class ChatDraft(
    val text: String = "",
    val model: String = "",
    val reasoning: String = "",
    val attachments: List<DraftAttachment> = emptyList(),
    val editing: String? = null,
    val submissionId: String = "",
    val submissionKey: String = "",
    /** The coding agent the first try of this submission left with; empty when the server picks. */
    val submissionProvider: String = "",
    val submissionModel: String = "",
    /** The key of this submission once its conversation has moved to a fallback model. */
    val submissionMovedKey: String = "",
    val provider: String = "",
    /** The coding agent whose catalog the choices come from. */
    val catalog: String = "",
    /** That coding agent was not the agent's own, or the agent was not read. */
    val catalogAsked: Boolean = false,
    val rejected: List<RejectedAttachment> = emptyList(),
    /** The next messages are plan turns until the user turns it off or implements a plan. */
    val plan: Boolean = false,
    val speed: String = "",
    /** The move to a fallback model these choices already know of. */
    val fallbackAt: Long = 0,
    /** Where an unsent new conversation will start; null for an existing one. */
    val target: ConversationTarget? = null,
    /** The new conversation page that writes this draft; another one still open no longer does. */
    val page: String? = null,
    /** The conversation already created for this first message, which has yet to reach it. */
    val created: String? = null,
    /** An unacknowledged comparison launch, including its retry identity and pinned base. */
    val comparison: build.cairn.contracts.StartModelComparisonInput? = null,
    /** Nobody chose the target's agent: it was only proposed, before the lists loaded. */
    val agentProposed: Boolean = false,
) {
    val kept
        get() = text.isNotBlank() || attachments.isNotEmpty()
}

/**
 * Only the latest successful reservation for a draft is kept in memory. An older page can clear
 * exactly the submitted files and unchanged text without retaining a second message body.
 */
internal class DraftReceipt(sent: ChatDraft) {
    val id = sent.submissionId
    val isComparison = sent.comparison != null
    private val body = fingerprint(sent.text)
    private val attachments = sent.attachments.mapTo(mutableSetOf()) { it.attachment.id }
    private val rejected = sent.rejected.mapTo(mutableSetOf()) { it.id }
    private val editing = sent.editing

    private fun fingerprint(text: String) =
        MessageDigest.getInstance("SHA-256").digest(text.toByteArray())

    fun remaining(draft: ChatDraft): ChatDraft {
        require(id.isNotBlank() && id == draft.submissionId)
        return draft.copy(
            text = if (body.contentEquals(fingerprint(draft.text))) "" else draft.text,
            attachments = draft.attachments.filterNot { it.attachment.id in attachments },
            rejected = draft.rejected.filterNot { it.id in rejected },
            editing = draft.editing.takeUnless { it == editing },
            submissionId = "",
            submissionKey = "",
            submissionProvider = "",
            submissionModel = "",
            submissionMovedKey = "",
            created = null,
            comparison = null,
        )
    }
}

/** Where a conversation starts: an agent, and a project or every project it may use. */
@Serializable data class ConversationTarget(val agent: String, val project: String)

/** A conversation's first message, sent from this device when it opened the conversation. */
data class FirstMessage(val message: ChatMessage, val openedAt: Long)
