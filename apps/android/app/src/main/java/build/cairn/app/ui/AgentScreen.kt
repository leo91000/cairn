@file:OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.AgentBrowserProfile
import build.cairn.contracts.AgentInput
import build.cairn.contracts.CreateAgentInput
import build.cairn.contracts.PluginGrantAccess
import build.cairn.contracts.ReplaceAgentInput
import build.cairn.contracts.ReplaceAgentPluginGrantsInput
import build.cairn.contracts.createAgent
import build.cairn.contracts.deleteAgent
import build.cairn.contracts.deleteAgentBrowserProfile
import build.cairn.contracts.getAgent
import build.cairn.contracts.getAgentBrowserProfile
import build.cairn.contracts.getAgentPluginGrants
import build.cairn.contracts.listAgents
import build.cairn.contracts.previewAgent
import build.cairn.contracts.replaceAgent
import build.cairn.contracts.replaceAgentPluginGrants
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject

/** Purple marks rights that can affect other agents or the whole installation. */
@Composable
internal fun powerColors(): Pair<Color, Color> =
    if (MaterialTheme.colorScheme.background.luminance() < 0.3f)
        Color(0xFF3A3054) to Color(0xFFCDBBFA)
    else Color(0xFFEDE7FB) to Color(0xFF5B3FB0)

private fun draftSaver() =
    Saver<MutableState<AgentDraft>, String>(
        save = { wireJson.encodeToString(AgentDraft.serializer(), it.value) },
        restore = { mutableStateOf(wireJson.decodeFromString(AgentDraft.serializer(), it)) },
    )

private fun agentSaver() =
    Saver<MutableState<Agent>, String>(
        save = { wireJson.encodeToString(Agent.serializer(), it.value) },
        restore = { mutableStateOf(wireJson.decodeFromString(Agent.serializer(), it)) },
    )

/** The review shown before saving sensitive changes. */
internal class PendingReview(
    val edited: Agent,
    val lines: List<ReviewLine>,
    val delegations: List<AgentDelegationEffect>,
    val nativeNodes: List<String>,
)

/**
 * The agent page: everything an agent can reach or do, configured in one place. An overview groups
 * the sections; each opens as a pushed screen. One draft covers the whole page and is saved from
 * the bottom bar. [agentId] is empty to create an agent.
 */
@Composable
fun AgentScreen(
    vm: CairnViewModel,
    state: Workspace,
    agentId: String,
    back: () -> Unit,
    chat: (String) -> Unit,
    navigate: (String) -> Unit,
    /** Leaves for the page of the agent just created. */
    created: (String) -> Unit,
    /** The section to open first, by its [AgentSection] name; the overview when empty. */
    initialSection: String = "",
) {
    val creating = agentId.isBlank()
    val server = state.agents.find { it.id == agentId }
    if (!creating && server == null) {
        Column(Modifier.fillMaxSize()) {
            DetailHeader("Agent", "", back) {}
            if (state.agents.isEmpty()) LinearProgressIndicator(Modifier.fillMaxWidth())
            else
                Empty(
                    "Agent introuvable",
                    "Cet agent a peut-être été supprimé. Revenez à la liste des agents.",
                )
        }
        return
    }
    AgentPage(
        vm,
        state,
        server ?: newAgent(),
        creating,
        back,
        chat,
        navigate,
        created,
        initialSection,
    )
}

@Composable
private fun AgentPage(
    vm: CairnViewModel,
    state: Workspace,
    loaded: Agent,
    creating: Boolean,
    back: () -> Unit,
    chat: (String) -> Unit,
    navigate: (String) -> Unit,
    created: (String) -> Unit,
    initialSection: String,
) {
    var baseline by rememberSaveable(saver = agentSaver()) { mutableStateOf(loaded) }
    var draft by rememberSaveable(saver = draftSaver()) { mutableStateOf(AgentDraft(loaded)) }
    var savedGrantsJson by rememberSaveable {
        mutableStateOf(wireJson.encodeToString(PluginGrantDraft.serializer(), PluginGrantDraft()))
    }
    var grantsJson by rememberSaveable { mutableStateOf(savedGrantsJson) }
    val savedGrants = wireJson.decodeFromString(PluginGrantDraft.serializer(), savedGrantsJson)
    val grants = wireJson.decodeFromString(PluginGrantDraft.serializer(), grantsJson)
    var grantsLoaded by rememberSaveable { mutableStateOf(creating) }
    var grantsError by remember { mutableStateOf<String?>(null) }
    var grantsAttempt by remember { mutableIntStateOf(0) }
    fun editGrants(value: PluginGrantDraft) {
        grantsJson = wireJson.encodeToString(PluginGrantDraft.serializer(), value)
    }
    var section by rememberSaveable {
        mutableStateOf(AgentSection.entries.find { it.name == initialSection }?.name)
    }
    var everything by rememberSaveable { mutableStateOf(false) }
    var tab by rememberSaveable {
        mutableStateOf(
            AgentSection.entries.find { it.name == section }?.tab
                ?: if (creating) AgentTab.Settings else AgentTab.Activity
        )
    }
    // Going back from a section returns to the tab that lists it.
    fun show(target: AgentSection) {
        tab = target.tab
        section = target.name
    }
    val overview = rememberLazyListState()
    var nodes by remember { mutableStateOf<List<ExecutionNode>>(emptyList()) }
    var nodesLoaded by remember { mutableStateOf(false) }
    // Without the machine list, node access cannot be changed safely.
    var nodesFailed by remember { mutableStateOf(false) }
    var nodesAttempt by remember { mutableIntStateOf(0) }
    var catalog by remember { mutableStateOf<PluginCatalog?>(null) }
    // Without the catalog, held grants cannot be checked: the section stays read-only.
    var catalogFailed by remember { mutableStateOf(false) }
    var catalogAttempt by remember { mutableIntStateOf(0) }
    var saving by remember { mutableStateOf(false) }
    var saveError by remember { mutableStateOf<String?>(null) }
    var errorSection by remember { mutableStateOf<AgentSection?>(null) }
    var conflict by rememberSaveable { mutableStateOf(false) }
    var review by remember { mutableStateOf<PendingReview?>(null) }
    var reapprove by remember { mutableStateOf(emptySet<String>()) }
    var discarding by remember { mutableStateOf(false) }
    // Where the reader was going when the unsaved changes stopped them.
    var leavingTo by remember { mutableStateOf<(() -> Unit)?>(null) }
    var reloadFailed by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    var browserProfile by remember { mutableStateOf<AgentBrowserProfile?>(null) }
    var browserProfileLoading by remember { mutableStateOf(false) }
    var browserProfileError by remember { mutableStateOf<String?>(null) }
    var browserProfileAttempt by remember { mutableIntStateOf(0) }
    var confirmDeleteBrowserProfile by remember { mutableStateOf(false) }
    var deletingBrowserProfile by remember { mutableStateOf(false) }
    var deleteBrowserProfileError by remember { mutableStateOf<String?>(null) }
    // A new agent keeps one creation identity: retrying after a lost response never creates a
    // second agent.
    val creation = rememberResourceSave("")
    val scope = rememberCoroutineScope()
    val agentId = baseline.id
    // A recovered identity already has an audience, even on the creation screen.
    val unpublished = creating && creation.id.isBlank()
    val main = agentId == MAIN_AGENT_ID
    // Account access applies at once and never joins the profile draft.
    val people = remember(agentId) { AgentPeople() }
    var peopleAttempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(agentId, peopleAttempt, unpublished) {
        if (!unpublished) people.load(vm, agentId)
    }
    LaunchedEffect(agentId, browserProfileAttempt, creating) {
        if (creating) return@LaunchedEffect
        browserProfileLoading = true
        browserProfileError = null
        try {
            browserProfile = vm.api.getAgentBrowserProfile(AgentInput(agentId))
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            browserProfileError = e.message ?: "Impossible de charger l’état du profil navigateur."
        } finally {
            browserProfileLoading = false
        }
    }

    LaunchedEffect(agentId, nodesAttempt) {
        try {
            nodes = vm.api.get("/nodes")
            nodesLoaded = true
            nodesFailed = false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            nodesLoaded = false
            nodesFailed = true
        }
    }
    LaunchedEffect(agentId, catalogAttempt) {
        try {
            catalog = vm.api.get("/plugins")
            catalogFailed = false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // A failed re-read leaves the catalog unknown, not as it was.
            catalog = null
            catalogFailed = true
        }
    }

    LaunchedEffect(agentId, grantsAttempt) {
        if (creating || grantsLoaded) return@LaunchedEffect
        try {
            val currentGrants = vm.api.getAgentPluginGrants(AgentInput(agentId))
            if (currentGrants.revision != baseline.revision)
                throw ApiException(
                    409,
                    "L’agent a changé. Rechargez-le avant de modifier ses droits.",
                )
            savedGrantsJson =
                wireJson.encodeToString(PluginGrantDraft.serializer(), currentGrants.draft())
            grantsJson = savedGrantsJson
            grantsLoaded = true
            grantsError = null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            grantsError = e.message
            if (e is ApiException && e.status == 409) {
                conflict = true
                saveError = "L’agent a changé. Rechargez-le avant de modifier ses droits."
            }
        }
    }
    val grantChanges = grants.key() != savedGrants.key()
    val changes =
        (agentChanges(baseline, draft) +
                if (grantChanges) listOf(AgentSection.Plugins) else emptyList())
            .distinct()
    val dirty = changes.isNotEmpty()
    // A newer saved version replaces an untouched page; a modified draft keeps its base so a
    // concurrent save is detected by the server.
    LaunchedEffect(loaded.revision, loaded) {
        if (!creating && !dirty && loaded != baseline) {
            val agentRevisionChanged = loaded.revision != baseline.revision
            baseline = loaded
            draft = AgentDraft(loaded)
            if (agentRevisionChanged) {
                grantsLoaded = false
                grantsError = null
                grantsAttempt++
            }
        }
    }

    // Existing MCP connections (owners load them): tool choices of deleted ones are never sent.
    val mcpIds = state.mcps.map { it.id }.toSet().takeIf { state.isOwner }
    val resources =
        AgentResources(
            state.projects,
            state.skills,
            state.mcps,
            nodes,
            catalog,
            nodesLoaded = nodesLoaded,
            skillsLoaded = state.skillsLoaded,
        )
    val errors = agentErrors(draft)
    val displayDraft =
        if (grantsLoaded)
            draft.copy(agent = draft.agent.copy(plugins = grants.grants.map { it.instanceId }))
        else draft
    val issues = agentIssues(displayDraft.agent, resources)
    val current = AgentSection.entries.find { it.name == section }

    // Keep the draft fixed while the submitted snapshot is being saved or reviewed.
    fun editDraft(change: (AgentDraft) -> AgentDraft) {
        if (saving || review != null) return
        draft = change(draft)
        if (!conflict) saveError = null
    }

    fun update(change: (Agent) -> Agent) = editDraft { it.copy(agent = change(it.agent)) }
    val startingFallback = rememberSaveable { mutableStateOf(false) }
    val editable = !saving && review == null
    StartFallback(vm, state, draft.agent, startingFallback, editable) { fallback ->
        update { it.copy(fallback = it.chosenFallback ?: fallback) }
    }

    // Tool choices of connections no longer granted stay in the draft, so granting the connection
    // again restores them; only granted ones are saved.
    fun access(change: (AccessPolicy) -> AccessPolicy) = update {
        it.copy(access = change(it.access))
    }
    fun leave() {
        when {
            current != null -> section = null
            dirty || (creating && draft.agent.name.isNotBlank()) -> {
                leavingTo = null
                discarding = true
            }
            else -> back()
        }
    }
    /** A conversation leads back to the Fil: it would lose the changes without a word. */
    fun leaveFor(open: () -> Unit) {
        if (!dirty) open()
        else {
            leavingTo = open
            discarding = true
        }
    }
    BackHandler(enabled = !saving) { leave() }

    suspend fun requireCodingAgentConnection(provider: String) {
        val catalog =
            checkNotNull(vm.refreshModels(provider, availabilityOnly = true)) {
                "Impossible de vérifier la connexion de cet assistant de code. Réessayez."
            }
        check(catalog.connected != false) {
            "Connectez ${providerLabel(provider)} ou choisissez un autre assistant de code."
        }
    }

    suspend fun requireFallbackConnection(next: AgentFallback?, saved: AgentFallback?) {
        val provider = next?.provider ?: return
        if (provider != saved?.provider) requireCodingAgentConnection(provider)
    }

    fun withSettings(agent: Agent, settings: build.cairn.contracts.AgentSettings) =
        agent.copy(
            name = settings.name,
            provider = settings.provider,
            description = settings.description,
            model = settings.model,
            reasoning = settings.reasoning,
            speed = settings.speed,
            fallback = settings.fallback,
            instructions = settings.instructions,
            timeoutMinutes = settings.timeoutMinutes,
            followupMode = settings.followupMode,
            access = settings.access,
            exclusiveNodes = settings.exclusiveNodes,
            nodePriorities = settings.nodePriorities,
            plugins = settings.plugins,
        )

    fun permissionsChanged(before: Agent, after: Agent) =
        agentChanges(before, AgentDraft(after)).any {
            it != AgentSection.Identity && it != AgentSection.Engine && it != AgentSection.Advanced
        }

    suspend fun retryAgentCreation(
        input: CreateAgentInput,
        rememberSubmission: (CreateAgentInput) -> Unit,
        latest: () -> CreateAgentInput,
    ): Agent {
        val agentId = input.creationId ?: return vm.api.createAgent(input)
        suspend fun recover(): Agent? =
            try {
                vm.api.getAgent(AgentInput(agentId))
            } catch (error: ApiException) {
                // A failed lookup is not a rejection of the earlier POST.
                if (error.status != 404) throw IllegalStateException(error.message, error)
                null
            }

        suspend fun submitReviewed(input: CreateAgentInput): Agent {
            requireCodingAgentConnection(input.settings.provider)
            requireFallbackConnection(
                withSettings(baseline, input.settings).chosenFallback,
                saved = null,
            )
            creation.replacePendingCreation(wireJson.encodeToJsonElement(input).jsonObject)
            rememberSubmission(input)
            return vm.api.createAgent(input)
        }

        val reviewed = latest().copy(creationId = agentId)
        if (
            input.settings.access.agentAdministration == true ||
                reviewed.settings.access.agentAdministration == true ||
                permissionsChanged(
                    withSettings(baseline, input.settings),
                    withSettings(baseline, reviewed.settings),
                )
        ) {
            return recover() ?: submitReviewed(reviewed)
        }
        try {
            requireCodingAgentConnection(input.settings.provider)
        } catch (connectionError: IllegalStateException) {
            if (connectionError is CancellationException) throw connectionError
            // Recover an existing agent without writing the original disconnected provider.
            recover()?.let {
                return it
            }

            val current = latest().copy(creationId = agentId)
            if (current.settings.provider == input.settings.provider) throw connectionError
            return submitReviewed(current)
        }
        return vm.api.createAgent(input)
    }

    suspend fun commit(
        edited: Agent,
        approved: List<String>,
        nativeNodes: List<String> = emptyList(),
    ) {
        val needsConnection =
            if (creating) creation.id.isBlank() && !creation.pendingCreation
            else edited.provider != baseline.provider
        if (needsConnection) requireCodingAgentConnection(edited.provider)
        // A creation still to confirm is recovered first: its new fallback is checked with the
        // update.
        if (!creation.pendingCreation)
            requireFallbackConnection(edited.chosenFallback, baseline.chosenFallback)

        // Explicit reapproval uses the revision-checked profile API, including grant-only edits.
        val profilePending =
            (creating && creation.id.isBlank()) ||
                profileChanged(baseline, edited) ||
                approved.isNotEmpty()
        var saved: Agent =
            when {
                !profilePending -> baseline
                creating -> {
                    // Once created, the agent's revision guards the recovery update, so a change
                    // made elsewhere meanwhile is reported as a conflict instead of overwritten.
                    val replaying = creation.pendingCreation
                    var original = edited
                    val createBody = {
                        agentSaveBody(
                                edited.copy(revision = ""),
                                approved,
                                mcpIds,
                                nativeNodeReviews = nativeNodes,
                            )
                            .let { JsonObject(it - "agentId" - "revision") }
                    }
                    val response =
                        try {
                            creation.save(
                                vm.api,
                                "/agents",
                                value = {
                                    agentSaveBody(
                                        // The agent a recovered creation finds can have a fallback
                                        // removed here meanwhile.
                                        withFallback(
                                            edited.copy(
                                                id = baseline.id,
                                                revision = baseline.revision,
                                            ),
                                            baseline,
                                            edited.chosenFallback,
                                        ),
                                        approved,
                                        mcpIds,
                                        nativeNodeReviews = nativeNodes,
                                    )
                                },
                                createValue = createBody,
                                onCreated = {
                                    baseline = wireJson.decodeFromJsonElement<Agent>(it)
                                    val trusted =
                                        original.access.agentAdministration == true ||
                                            baseline.access.agentAdministration == true ||
                                            edited.access.agentAdministration == true
                                    val mismatch =
                                        if (trusted)
                                            agentChanges(baseline, AgentDraft(edited)).isNotEmpty()
                                        else permissionsChanged(baseline, edited)
                                    if (replaying && (mismatch || grantChanges)) {
                                        // Only a reload can bind the matching plugin revision.
                                        conflict = true
                                        draft = draft.rebased(original, baseline, mcpIds)
                                        throw ApiException(
                                            409,
                                            "L’administration des agents a changé. Rechargez cet agent.",
                                        )
                                    }
                                },
                                request = { method, _, payload ->
                                    val saved =
                                        if (method == "POST") {
                                            val input =
                                                wireJson.decodeFromJsonElement<CreateAgentInput>(
                                                    payload
                                                )
                                            original = withSettings(edited, input.settings)
                                            if (replaying)
                                                retryAgentCreation(
                                                    input,
                                                    {
                                                        original = withSettings(edited, it.settings)
                                                    },
                                                ) {
                                                    wireJson.decodeFromJsonElement<
                                                        CreateAgentInput
                                                    >(
                                                        createBody()
                                                    )
                                                }
                                            else vm.api.createAgent(input)
                                        } else {
                                            if (edited.provider != baseline.provider)
                                                requireCodingAgentConnection(edited.provider)
                                            if (replaying)
                                                requireFallbackConnection(
                                                    edited.chosenFallback,
                                                    baseline.chosenFallback,
                                                )
                                            vm.api.replaceAgent(
                                                wireJson.decodeFromJsonElement<ReplaceAgentInput>(
                                                    payload
                                                )
                                            )
                                        }
                                    wireJson.encodeToJsonElement(saved)
                                },
                            )
                        } catch (e: Exception) {
                            if (e is CancellationException) throw e
                            // The agent exists; only the edits made since its creation failed.
                            val conflicting = e is ApiException && e.status == 409
                            if (creation.id.isBlank() || conflicting) throw e
                            throw IllegalStateException(
                                "Agent enregistré, mais les dernières modifications n’ont pas été enregistrées. Réessayez. ${e.message.orEmpty()}"
                                    .trim()
                            )
                        }
                    wireJson.decodeFromJsonElement<Agent>(response)
                }
                else ->
                    vm.api.replaceAgent(
                        wireJson.decodeFromJsonElement<ReplaceAgentInput>(
                            agentSaveBody(
                                edited,
                                approved,
                                mcpIds,
                                nativeNodeReviews = nativeNodes,
                            )
                        )
                    )
            }

        baseline = saved
        draft = AgentDraft(saved)
        if (grantChanges) {
            val updated =
                vm.api.replaceAgentPluginGrants(
                    ReplaceAgentPluginGrantsInput(
                        saved.id,
                        grants.grants,
                        saved.revision,
                        grants.runCredentialInstances,
                    )
                )
            savedGrantsJson =
                wireJson.encodeToString(PluginGrantDraft.serializer(), updated.draft())
            grantsJson = savedGrantsJson
            saved =
                saved.copy(
                    revision = updated.revision,
                    plugins =
                        updated.grants
                            .filter { it.access is PluginGrantAccess.A }
                            .map { it.instanceId },
                )
            baseline = saved
            draft = AgentDraft(saved)
        }
        if (profilePending || grantChanges) {
            Analytics.track(
                if (creating) "agent_created" else "agent_updated",
                mapOf(
                    "coding_agent" to saved.provider,
                    "followup_mode" to (saved.followupMode ?: "autonomous"),
                    "agent_administration" to (saved.access.agentAdministration == true),
                    "fallback_agent" to (saved.chosenFallback?.provider ?: "none"),
                ),
            )
        }
        try {
            vm.refresh()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            // The agent is saved; saving again only retries the reload.
            reloadFailed = true
            throw IllegalStateException(
                "Agent enregistré, mais le rechargement a échoué. Réessayez."
            )
        }
        reloadFailed = false
        if (!creating) browserProfileAttempt++
        vm.notify(if (creating) "Agent créé" else "Agent enregistré")
        if (creating) created(saved.id)
    }
    fun fail(error: Exception) {
        if (error is CancellationException) throw error
        conflict = error is ApiException && error.status == 409
        saveError =
            if (conflict && creating && grantChanges && baseline.access.agentAdministration == true)
                "Agent retrouvé. Rechargez-le pour vérifier les accès aux plugins en attente."
            else if (conflict)
                "Cet agent a été modifié ailleurs. Rechargez-le pour reprendre vos modifications sur sa dernière version."
            else if (creating && creation.pendingCreation)
                "Sauvegarde de l’agent non confirmée. Réessayez pour retrouver le même agent. ${error.message.orEmpty()}"
                    .trim()
            else error.message ?: "L’enregistrement a échoué."
        errorSection = if (conflict) null else sectionOfError(error.message.orEmpty())
    }
    fun save() {
        if (saving || conflict || errors.isNotEmpty()) return
        val edited = draft.resolved()
        saving = true
        saveError = null
        scope.launch {
            try {
                // The agent is saved; only its reload failed.
                if (reloadFailed && !dirty && !creating) {
                    commit(edited, emptyList())
                    return@launch
                }
                val preview =
                    if (unpublished) null
                    else
                        vm.api.previewAgent(
                            wireJson.decodeFromJsonElement<ReplaceAgentInput>(
                                agentSaveBody(
                                    edited.copy(id = agentId, revision = baseline.revision),
                                    mcpIds = mcpIds,
                                )
                            )
                        )
                var lines =
                    agentReview(
                        baseline,
                        edited,
                        resources,
                        preview,
                    ) +
                        pluginGrantReview(
                            savedGrants,
                            grants,
                            catalog,
                            if (savedGrants.key() == grants.key()) emptyMap()
                            else resolveGrantReviewPaths(vm.api, catalog, grants),
                        )
                if (lines.any { it.kind == ReviewKind.Power || it.kind == ReviewKind.Access }) {
                    if (!unpublished) {
                        people.load(vm, agentId)
                        if (people.error != null || !people.loaded)
                            error(
                                people.error
                                    ?: "Impossible de charger les personnes ayant accès à cet agent."
                            )
                    }
                    val audience =
                        agentReviewAudience(
                            state.session.account?.email.orEmpty(),
                            people.rows,
                            preview?.hookRules.orEmpty(),
                        )
                    // Plugin grant changes are access too, so the audience line follows them.
                    lines = lines + audienceReviewLine(audience, edited.access.installation)
                }
                if (needsReview(lines, preview)) {
                    val suspended = preview?.suspendedDelegations().orEmpty()
                    reapprove = preview?.preselectedReapprovals().orEmpty()
                    review =
                        PendingReview(
                            edited,
                            lines,
                            suspended,
                            edited.nativeReviewNodes(resources),
                        )
                } else commit(edited, emptyList())
            } catch (e: Exception) {
                fail(e)
            } finally {
                saving = false
            }
        }
    }
    fun reload() {
        val keepGrantEdits = grantChanges
        saving = true
        scope.launch {
            var attemptedFreshGrantRead = false
            try {
                val base = baseline
                val theirs =
                    vm.api.listAgents(build.cairn.contracts.ListAgentsInput()).agents.find {
                        it.id == agentId
                    } ?: error("Cet agent n’existe plus.")
                // Tool choices of connections deleted meanwhile cannot be saved: read the
                // connections again first.
                val refreshed = runCatching { vm.refresh() }.isSuccess
                val fresh = vm.state.value
                val freshMcps =
                    fresh.mcps.map { it.id }.toSet().takeIf { refreshed && fresh.isOwner }
                // Supplier merging depends on the current instance-to-package mapping. Do not
                // guess when a concurrently added instance is missing from the stale catalog.
                val freshCatalog =
                    if (keepGrantEdits) vm.api.get<PluginCatalog>("/plugins") else null
                attemptedFreshGrantRead = true
                val freshGrants = vm.api.getAgentPluginGrants(AgentInput(agentId))
                if (freshGrants.revision != theirs.revision)
                    throw ApiException(409, "L’agent a changé pendant le rechargement. Réessayez.")

                // Do not rebase onto a profile revision until its matching grants are known too.
                val rebasedDraft = draft.rebased(base, theirs, freshMcps)
                val baseGrants = savedGrants
                val localGrants = grants
                val refreshedGrantsJson =
                    wireJson.encodeToString(PluginGrantDraft.serializer(), freshGrants.draft())
                val rebasedGrantsJson =
                    if (keepGrantEdits) {
                        val packageByInstance =
                            freshCatalog!!.connections.associate { it.id to it.pluginId }
                        wireJson.encodeToString(
                            PluginGrantDraft.serializer(),
                            mergePluginGrantDrafts(
                                baseGrants,
                                localGrants,
                                freshGrants.draft(),
                                packageByInstance,
                            ),
                        )
                    } else {
                        refreshedGrantsJson
                    }
                baseline = theirs
                draft = rebasedDraft
                savedGrantsJson = refreshedGrantsJson
                grantsJson = rebasedGrantsJson
                grantsLoaded = true
                grantsError = null
                if (freshCatalog != null) catalog = freshCatalog
                // Machines and plugin instances may have changed elsewhere too; until read again
                // they are unknown.
                nodesAttempt++
                if (!keepGrantEdits) catalogAttempt++
                browserProfileAttempt++
                saveError = null
                conflict = false
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // A failed refresh leaves both the draft's base and the current grant state
                // unknown. A catalog failure leaves the local grant draft intact and retryable.
                conflict = true
                if (attemptedFreshGrantRead || keepGrantEdits) grantsLoaded = false
                grantsError = e.message
                errorSection = null
                saveError = e.message ?: "Impossible de confirmer les droits actuels. Réessayez."
            } finally {
                saving = false
            }
        }
    }

    val usable = !creating && canUseAgent(state.usableAgents, agentId)
    Column(Modifier.fillMaxSize().testTag("agent-page")) {
        val activity =
            if (current == null && tab == AgentTab.Activity)
                rememberAgentActivity(
                    vm,
                    state,
                    agentId,
                    openChat = { id -> leaveFor { navigate("chat/${segment(id)}") } },
                    navigate,
                    everything,
                    showEverything = { everything = true },
                )
            else null
        if (current == null)
            AgentOverviewPage(
                draft.agent,
                creating,
                tab,
                { tab = it },
                overview,
                working = !creating && agentWorks(vm, state, agentId),
                modifier = Modifier.weight(1f),
                header = { named, modifier ->
                    AgentHeader(
                        draft.agent,
                        creating,
                        main,
                        named,
                        back = ::leave,
                        chat = { leaveFor { chat(agentId) } }.takeIf { usable },
                        delete = { deleting = true },
                        modifier,
                    )
                },
                issues = { AgentIssues(issues, ::show) },
                activity = activity,
            ) {
                Column(Modifier.padding(horizontal = 20.dp)) {
                    AgentOverview(
                        tab,
                        displayDraft,
                        resources,
                        unpublished,
                        errors.keys + listOfNotNull(errorSection),
                        changes.toSet(),
                        state.modelCatalog(displayDraft.agent.provider).models,
                        people,
                        grantsLoaded,
                        grantsError,
                        ::show,
                    )
                }
            }
        else {
            val name = draft.agent.name.ifBlank { "Nouvel agent" }
            SignalPageHeader(
                current.title,
                if (current.tab == AgentTab.Settings) "Réglages de $name" else "Accès de $name",
                ::leave,
                action = {
                    val help = sectionHelp(current, draft.agent, baseline.name)
                    if (help == null) Spacer(Modifier.size(48.dp)) else HelpTip(current.title, help)
                },
            )
            Column(
                Modifier.weight(1f)
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                errors[current]?.let { InlineError(it) }
                if (errorSection == current) saveError?.let { InlineError(it) }
                when (current) {
                    AgentSection.Projects ->
                        if (main) LockedSection()
                        else
                            ProjectsSection(
                                draft.agent.access,
                                state.projects,
                                chooseAll = { all -> editDraft { it.withAllProjects(all) } },
                            ) { change ->
                                access(change)
                            }
                    AgentSection.Skills ->
                        if (main) LockedSection()
                        else
                            SkillsSection(draft.agent.access, state.skills, state.projects) { change
                                ->
                                access(change)
                            }
                    AgentSection.Mcp ->
                        if (main) LockedSection()
                        else
                            McpSection(
                                draft.agent.access,
                                state.mcps,
                                { navigate("mcps") },
                                ::access,
                            )
                    AgentSection.Plugins ->
                        if (catalog == null || !grantsLoaded) {
                            Text(
                                grantsError
                                    ?: if (catalogFailed) "Impossible de charger les plugins."
                                    else "Chargement des droits…"
                            )
                            val held =
                                if (grantsLoaded) grants.grants.map { it.instanceId }
                                else draft.agent.plugins
                            if (held.isNotEmpty())
                                Text(
                                    if (held.size == 1) "1 instance accordée :"
                                    else "${held.size} instances accordées :"
                                )
                            held.forEach { Text(it) }
                            TextButton({
                                catalogAttempt++
                                grantsAttempt++
                            }) {
                                Text("Réessayer")
                            }
                        } else {
                            if (state.isOwner && !creating)
                                AgentSecretReferences(
                                    vm.api,
                                    agentId,
                                    enabled = !saving && grants == savedGrants,
                                )
                            PluginGrantEditor(
                                vm.api,
                                catalog!!,
                                grants,
                                ::editGrants,
                                agentId,
                                navigate,
                                enabled = !saving,
                            )
                        }
                    AgentSection.Nodes ->
                        NodesSection(
                            draft.agent,
                            nodes,
                            nodesLoaded,
                            nodesFailed,
                            retry = { nodesAttempt++ },
                            change = ::update,
                        )
                    AgentSection.Sandbox ->
                        SandboxSection(
                            draft.agent.access.sandbox,
                            draft.agent.access.backend,
                            acp = draft.agent.provider == ACP,
                        ) { value ->
                            access { it.copy(sandbox = value) }
                        }
                    AgentSection.Powers ->
                        PowersSection(
                            draft.agent,
                            creating,
                            saving,
                            nodes,
                            nodesLoaded,
                            browserProfile,
                            browserProfileLoading,
                            browserProfileError,
                            deletingBrowserProfile,
                            onDeleteBrowserProfile = {
                                deleteBrowserProfileError = null
                                confirmDeleteBrowserProfile = true
                            },
                            ::show,
                            ::access,
                        )
                    AgentSection.Identity ->
                        IdentitySection(
                            vm,
                            state,
                            baseline,
                            draft.agent,
                            creating,
                            enabled = !saving,
                            update = ::update,
                        )
                    AgentSection.Engine ->
                        EngineSection(
                            vm,
                            state,
                            draft.agent,
                            ::update,
                            !creating && !dirty,
                            saved = baseline.takeUnless { creating && creation.id.isBlank() },
                            startingFallback = startingFallback,
                            resources = resources,
                            open = ::show,
                            openConnections = { navigate("connections") },
                        ) {
                            navigate(
                                "agents/${draft.agent.id}/configuration/${draft.agent.provider}"
                            )
                        }
                    AgentSection.Advanced ->
                        AdvancedSection(
                            draft.timeout,
                            !saving,
                            draft.agent.followupMode ?: "autonomous",
                            { mode ->
                                update { it.copy(followupMode = mode) }
                            },
                        ) { timeout ->
                            editDraft { it.copy(timeout = timeout) }
                        }
                    AgentSection.People ->
                        PeopleSection(
                            vm,
                            state,
                            people,
                            agentId,
                            baseline.name,
                            unpublished,
                            // Access applies at once to the saved agent: warn for either state.
                            baseline.access.installation || draft.agent.access.installation,
                            powerColors(),
                            scope,
                            retry = { peopleAttempt++ },
                        )
                }
            }
        }
        // Kept while saving: the save ends once the workspace has reloaded.
        if (dirty || creating || saving || saveError != null)
            SaveBar(
                changes.size,
                creating,
                saving,
                errors,
                if (conflict) saveError ?: "Rechargez cet agent pour vérifier ses droits."
                else saveError.takeIf { errorSection == null || errorSection != current },
                errorSection,
                conflict,
                retryable = reloadFailed,
                discard = {
                    if (creating) discarding = true
                    else {
                        draft = AgentDraft(baseline)
                        grantsJson = savedGrantsJson
                        saveError = null
                        conflict = false
                    }
                },
                save = ::save,
                reload = ::reload,
                open = ::show,
            )
        else if (current == null && usable)
            AgentTaskField(DockAgent(baseline.name, agentId)) { chat(agentId) }
    }

    review?.let { pending ->
        ReviewDialog(
            pending,
            reapprove,
            saving,
            toggle = { id, on -> reapprove = if (on) reapprove + id else reapprove - id },
            dismiss = { review = null },
        ) {
            review = null
            saving = true
            scope.launch {
                try {
                    commit(pending.edited, reapprove.toList(), pending.nativeNodes)
                } catch (e: Exception) {
                    fail(e)
                } finally {
                    saving = false
                }
            }
        }
    }
    if (discarding)
        AlertDialog(
            onDismissRequest = { discarding = false },
            title = { Text("Quitter sans enregistrer ?") },
            text = {
                Text(
                    when {
                        unpublished && !creation.pendingCreation -> "Cet agent ne sera pas créé."
                        changes.isEmpty() -> "Les modifications non enregistrées seront perdues."
                        changes.size == 1 -> "La modification non enregistrée sera perdue."
                        else -> "Les ${changes.size} modifications non enregistrées seront perdues."
                    }
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        discarding = false
                        draft = AgentDraft(baseline)
                        grantsJson = savedGrantsJson
                        (leavingTo ?: back)()
                    }
                ) {
                    Text("Quitter")
                }
            },
            dismissButton = {
                TextButton(onClick = { discarding = false }) { Text("Continuer") }
            },
        )
    if (confirmDeleteBrowserProfile)
        Confirm(
            "Supprimer le profil navigateur ?",
            "Les cookies, sessions et données de sites chiffrés pour « ${baseline.name} » seront définitivement supprimés.",
            deletingBrowserProfile,
            deleteBrowserProfileError,
            {
                if (!deletingBrowserProfile) {
                    confirmDeleteBrowserProfile = false
                    deleteBrowserProfileError = null
                }
            },
        ) {
            scope.launch {
                deletingBrowserProfile = true
                deleteBrowserProfileError = null
                try {
                    val result = vm.api.deleteAgentBrowserProfile(AgentInput(agentId))
                    Analytics.track(
                        "agent_browser_profile_deleted",
                        mapOf("had_profile" to result.deleted),
                    )
                    confirmDeleteBrowserProfile = false
                    deleteBrowserProfileError = null
                    vm.notify(
                        if (result.deleted) "Profil navigateur supprimé"
                        else "Aucun profil navigateur enregistré"
                    )
                    browserProfileAttempt++
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    deleteBrowserProfileError =
                        e.message ?: "Impossible de supprimer le profil navigateur."
                } finally {
                    deletingBrowserProfile = false
                }
            }
        }
    if (deleting)
        Confirm(
            "Supprimer « ${baseline.name} » ?",
            "Les règles qui utilisent cet agent perdront leurs droits.",
            state.busy,
            state.error,
            { deleting = false },
        ) {
            vm.perform {
                api.deleteAgent(AgentInput(agentId))
                Analytics.track("agent_deleted")
                refresh()
                notify("Suppression effectuée")
                deleting = false
                back()
            }
        }
}
