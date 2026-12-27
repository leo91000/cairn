package build.cairn.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.CreateProjectInput
import build.cairn.contracts.ImportProjectInput
import build.cairn.contracts.ListPluginPackagesInput
import build.cairn.contracts.ProjectInput
import build.cairn.contracts.ProjectSettings
import build.cairn.contracts.ReplaceProjectInput
import build.cairn.contracts.createProject
import build.cairn.contracts.deleteProject
import build.cairn.contracts.importProject
import build.cairn.contracts.listPluginPackages
import build.cairn.contracts.replaceProject
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.supervisorScope
import kotlinx.serialization.json.*
import kotlinx.serialization.json.decodeFromJsonElement

/** What a project's conversations are doing, in a few words; null when nothing is. */
internal fun projectActivity(feed: Feed): String? {
    val needsYou = feed.forYou.filter { it.kind != FeedKind.UNREAD_CHAT }
    val questions = needsYou.count { it.kind == FeedKind.QUESTION }
    return when {
        questions > 0 -> plural(questions, "question")
        needsYou.isNotEmpty() -> "${needsYou.size} à traiter"
        feed.running.isNotEmpty() -> "${feed.running.size} en cours"
        feed.unread.isNotEmpty() -> "${feed.unread.size} à lire"
        else -> null
    }
}

private fun Project.place() =
    listOf(origin.ifBlank { path }, baseBranch).filter { it.isNotBlank() }.joinToString(" · ")

/**
 * Reads the projects and the agents that open them again while a page shows them, as they may
 * change elsewhere. True while the server cannot list them.
 */
@Composable
internal fun rememberProjectsFailure(vm: CairnViewModel): Boolean {
    var failed by remember { mutableStateOf(false) }
    Poll("projects", 30_000) {
        failed =
            try {
                // One list that cannot be read must not stop the other.
                supervisorScope {
                    val projects = async { vm.refreshProjects() }
                    val agents = async {
                        vm.refreshUsableAgents()
                        vm.refreshAgentList()
                    }
                    joinAll(projects, agents)
                    projects.await()
                    agents.await()
                }
                false
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // A signed-out session must still return to the login screen.
                if (e is ApiException && e.status == 401) vm.report(e)
                true
            }
    }
    return failed
}

/** A list never read: still on its way, or refused for now. */
@Composable
internal fun Unlisted(unavailable: String, failed: Boolean) {
    if (failed) Note("$unavailable Nouvel essai dans quelques instants.")
    else LinearProgressIndicator(Modifier.fillMaxWidth().padding(vertical = 12.dp))
}

/** Enough projects to need a field to find one. */
private const val SEARCHED_PROJECTS = 8

/** The repositories agents may open, with what happens in each. */
@Composable
internal fun ProjectsScreen(
    vm: CairnViewModel,
    state: Workspace,
    back: () -> Unit,
    open: (String) -> Unit,
) {
    var creating by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    val failed = rememberProjectsFailure(vm)
    val live = rememberFilConversations(vm, state)
    val chats = live.state?.chats.orEmpty()
    val now = rememberFeedClock()
    val activity =
        remember(chats, state.usableAgents, now) {
            chats
                .groupBy { it.projectId }
                .mapValues { (_, own) ->
                    projectActivity(buildFeed(own, vm.localReads, now, state.usableAgents, chats))
                }
        }
    SignalPage(
        "Projets",
        back,
        Modifier.testTag("projects"),
        action = {
            if (state.isOwner)
                RoundAction(
                    "Ajouter un projet",
                    CairnIcons.Plus,
                    container = MaterialTheme.colorScheme.primary,
                    content = MaterialTheme.colorScheme.onPrimary,
                    outlined = false,
                ) {
                    vm.clearMessage()
                    creating = true
                }
            else Spacer(Modifier.size(48.dp))
        },
    ) {
        live.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        if (state.projects.size >= SEARCHED_PROJECTS)
            SearchField("Rechercher un projet", query) { query = it }
        val listed =
            if (state.projects.size < SEARCHED_PROJECTS) state.projects
            else
                state.projects.filter {
                    "${it.name} ${it.path} ${it.origin}".contains(query.trim(), true)
                }
        listed.forEachIndexed { index, project ->
            if (index > 0) RowDivider()
            val tint = identityColor(project.id)
            SignalRow(
                project.name,
                project.place(),
                Modifier.testTag("project-row"),
                leading = { RowMark(CairnIcons.Folder, tint, tint.copy(alpha = .12f)) },
                trailing = { RowEnd(activity[project.id]) },
            ) {
                vm.clearMessage()
                open(project.id)
            }
        }
        if (state.knownProjects == null) Unlisted("Projets indisponibles.", failed)
        else
            Note(
                when {
                    state.projects.isEmpty() -> "Aucun projet pour l’instant."
                    listed.isEmpty() -> "Aucun projet ne correspond."
                    state.isOwner ->
                        "Un projet est un dépôt que vos agents peuvent ouvrir. Leur accès se règle sur la page de chaque agent."
                    else -> "Un projet est un dépôt que vos agents peuvent ouvrir."
                },
                Modifier.padding(top = 16.dp),
            )
    }
    if (creating) ProjectEditor(vm, state, null) { creating = false }
}

/** The rules that start a conversation in the project; null while they are not read. */
internal fun projectRules(rules: List<JsonObject>?, project: String): List<JsonObject>? =
    rules?.filter { rule ->
        rule.list("startedProjectIds").any { (it as? JsonPrimitive)?.contentOrNull == project }
    }

/** Whether the installation is too old to say where its rules start work. */
internal fun rulesHideProjects(rules: List<JsonObject>?): Boolean =
    rules?.any { it["startedProjectIds"] !is JsonArray } == true

/**
 * One project: its conversations, the rules that start work in it, who may work in it, and where it
 * comes from.
 */
@Composable
internal fun ProjectScreen(
    vm: CairnViewModel,
    state: Workspace,
    id: String,
    back: () -> Unit,
    openChat: (String) -> Unit,
    openConnections: () -> Unit,
    showInFil: () -> Unit,
    /** Starts a conversation in the project with this agent. */
    chat: (String) -> Unit,
    navigate: (String) -> Unit,
) {
    val project = state.projects.find { it.id == id }
    val failed = rememberProjectsFailure(vm)
    if (project == null) {
        SignalPage("Projet", back) {
            if (state.knownProjects == null) Unlisted("Projets indisponibles.", failed)
            else Note("Ce projet n’existe plus.")
        }
        return
    }
    var editing by rememberSaveable { mutableStateOf(false) }
    var deleting by rememberSaveable { mutableStateOf(false) }
    val live = rememberFilConversations(vm, state)
    val deletion = rememberConversationDeletion(vm)
    val everyChat = live.state?.chats?.filter { it.id !in deletion.hidden }
    val browser =
        rememberFeedBrowser(
            vm,
            state,
            everyChat?.filter { it.projectId == id },
            everyChat,
            deletion,
            openChat,
            openConnections,
        )
    val agents =
        state.agents.filter {
            canUseAgent(state.usableAgents, it.id) && allows(it, id)
        }
    // With its agent left blank, the list opens above this page: Back returns here.
    val rules = rememberUsedRules(vm, "projects", "/hook-rules", "rules?agent=", navigate)
    val starter = agents.find { it.id == agentFor(state.agents, state.usableAgents, id) }

    Column(Modifier.fillMaxSize().testTag("project")) {
        SignalPageHeader(project.name, project.place(), back) {
            if (state.isOwner)
                ProjectMenu(
                    edit = {
                        vm.clearMessage()
                        editing = true
                    },
                    delete = {
                        vm.clearMessage()
                        deleting = true
                    },
                )
            else Spacer(Modifier.size(48.dp))
        }
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth(),
            contentPadding = PaddingValues(bottom = 24.dp),
        ) {
            projectConversations(browser, everyChat == null, live.error, showInFil)
            val untold = rulesHideProjects(rules.listed)
            usedRules(
                rules,
                "Règles qui lancent un travail ici",
                "Aucune règle ne désigne ce projet.",
                projectRules(rules.listed, id).takeUnless { untold },
                "Cette installation n’indique pas encore quelles règles lancent un travail ici. Mettez-la à jour pour les voir."
                    .takeIf { untold },
            )
            item(key = "agents") {
                ProjectAgents(agents, state.agentsLoaded, failed, state.isOwner) {
                    navigate("agents/${segment(it)}")
                }
            }
            item(key = "repository") {
                ProjectRepository(state, project, navigate) {
                    vm.clearMessage()
                    editing = true
                }
            }
        }
        if (starter != null)
            AgentTaskField(
                DockAgent(starter.name, starter.id),
                "Lancer une tâche dans ${project.name}…",
            ) {
                chat(starter.id)
            }
    }
    if (editing) ProjectEditor(vm, state, project) { editing = false }
    if (deleting)
        Confirm(
            "Supprimer ce projet ?",
            "Le serveur refusera la suppression si une tâche utilise encore ce projet.",
            state.busy,
            state.error,
            { deleting = false },
        ) {
            vm.perform {
                api.deleteProject(ProjectInput(id))
                Analytics.track("project_deleted")
                deleting = false
                back()
                refresh()
            }
        }
}

@Composable
private fun ProjectMenu(edit: () -> Unit, delete: () -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        RoundAction("Plus d’actions", CairnIcons.More) { open = true }
        DropdownMenu(open, { open = false }) {
            DropdownMenuItem(
                text = { Text("Modifier") },
                leadingIcon = { Icon(CairnIcons.Pencil, null, Modifier.size(20.dp)) },
                onClick = {
                    open = false
                    edit()
                },
            )
            DropdownMenuItem(
                text = { Text("Supprimer", color = MaterialTheme.colorScheme.error) },
                leadingIcon = {
                    Icon(
                        CairnIcons.Trash,
                        null,
                        Modifier.size(20.dp),
                        tint = MaterialTheme.colorScheme.error,
                    )
                },
                onClick = {
                    open = false
                    delete()
                },
            )
        }
    }
}

/** Finished conversations shown here; the Fil holds the others. */
private const val RECENT_IN_PROJECT = 3

private val SectionInset = Modifier.widthIn(max = 760.dp).padding(start = 20.dp, end = 8.dp)

private fun LazyListScope.projectConversations(
    browser: FeedBrowser,
    loading: Boolean,
    error: String?,
    showInFil: () -> Unit,
) {
    val feed = browser.feed
    val current = feed.forYou + feed.unread + feed.running + feed.waiting
    val shown = (current + feed.recent.take(RECENT_IN_PROJECT)).distinctBy { it.key }
    item(key = "conversations") {
        Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
            SignalSection(
                "Conversations",
                feed.all.size.takeUnless { loading },
                SectionInset,
                action = "Ouvrir dans le Fil",
                onAction = showInFil,
            )
            if (loading && error == null)
                LinearProgressIndicator(Modifier.fillMaxWidth().padding(horizontal = 20.dp))
            error?.let {
                Text(
                    it,
                    Modifier.padding(horizontal = 20.dp),
                    color = MaterialTheme.colorScheme.error,
                )
            }
            if (!loading && shown.isEmpty())
                Note("Aucune conversation dans ce projet.", Modifier.padding(horizontal = 20.dp))
        }
    }
    conversations(browser, shown)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ProjectAgents(
    agents: List<Agent>,
    loaded: Boolean,
    failed: Boolean,
    owner: Boolean,
    open: (String) -> Unit,
) {
    Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
        SignalSection("Agents avec accès", agents.size.takeIf { loaded }, SectionInset)
        if (!loaded) {
            Box(Modifier.padding(horizontal = 20.dp)) {
                Unlisted("Agents indisponibles.", failed)
            }
            return@Column
        }
        if (agents.isEmpty()) {
            Note(
                if (owner) "Aucun agent ne peut ouvrir ce projet."
                else "Aucun agent que vous pouvez utiliser n’ouvre ce projet.",
                Modifier.padding(horizontal = 20.dp),
            )
            return@Column
        }
        SignalCard(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            padding = PaddingValues(12.dp),
        ) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                agents.forEach { agent ->
                    Column(
                        Modifier.width(84.dp)
                            .clip(RoundedCornerShape(14.dp))
                            .then(
                                if (owner) Modifier.clickable(role = Role.Button) { open(agent.id) }
                                else Modifier
                            )
                            .padding(6.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        AgentAvatar(agent.name, agent.id, 44.dp)
                        Text(
                            agent.name,
                            style = MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ProjectRepository(
    state: Workspace,
    project: Project,
    navigate: (String) -> Unit,
    edit: () -> Unit,
) {
    val openLink = rememberExternalLinkOpener()
    Column(Modifier.widthIn(max = 760.dp).fillMaxWidth().padding(horizontal = 20.dp)) {
        SignalSection("Dépôt")
        if (project.description.isNotBlank()) Note(project.description)
        SignalRow(
            "Démarrer depuis",
            if (project.sourceMode == "local") "Branche locale ${project.baseBranch}"
            else "Dernière version distante de ${project.baseBranch}",
            leading = { RowMark(CairnIcons.Branch) },
            onClick = edit.takeIf { state.isOwner },
        )
        if (project.path.isNotBlank()) {
            RowDivider()
            Place("Dossier sur le serveur", project.path, CairnIcons.Folder)
        }
        if (project.origin.isNotBlank()) {
            RowDivider()
            Place("Dépôt distant", project.origin, CairnIcons.External) {
                if (project.origin.startsWith("https://"))
                    TextButton(
                        onClick = {
                            if (openLink(project.origin))
                                Analytics.track("project_repository_opened")
                        }
                    ) {
                        Text("Ouvrir")
                    }
            }
        }
        val skills = state.skills.filter { it.scope == project.id }
        if (skills.isEmpty()) return@Column
        RowDivider()
        SpaceRow(
            "Skills du projet",
            namesSummary(skills.map { it.name }),
            CairnIcons.Book,
            skills.size,
        ) {
            navigate("skills")
        }
    }
}

/** An address in full, which may be long and is worth copying. */
@Composable
private fun Place(
    title: String,
    address: String,
    icon: ImageVector,
    action: @Composable () -> Unit = {},
) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 60.dp).padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        RowMark(icon)
        Column(Modifier.weight(1f)) {
            Text(
                title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
            )
            Code(address)
        }
        action()
    }
}

@Composable
internal fun ProjectEditor(
    vm: CairnViewModel,
    state: Workspace,
    initial: Project?,
    close: () -> Unit,
) {
    var form by
        rememberForm(
            ProjectSettings(
                name = initial?.name.orEmpty(),
                path = initial?.path.orEmpty(),
                description = initial?.description.orEmpty(),
                baseBranch = initial?.baseBranch ?: "main",
                sourceMode = initial?.sourceMode ?: "remote",
            )
        )
    var baseBranch by rememberSaveable { mutableStateOf(initial?.baseBranch ?: "main") }
    var revision by rememberSaveable { mutableStateOf(initial?.revision.orEmpty()) }
    val saving = rememberResourceSave(initial?.takeIf { it.revision.isNotEmpty() }?.id.orEmpty())
    var saveError by rememberSaveable { mutableStateOf<String?>(null) }
    // "local", or the key of a plugin's project source to import from.
    var mode by rememberSaveable { mutableStateOf("local") }
    var instanceChoice by rememberSaveable { mutableStateOf("") }
    var item by rememberSaveable { mutableStateOf("") }
    val creating = saving.id.isEmpty()
    var catalog by remember { mutableStateOf<PluginCatalog?>(null) }
    if (creating)
        LaunchedEffect(Unit) {
            // Without the catalogue, projects can still be added from a server folder.
            catalog =
                runCatching { vm.api.listPluginPackages(ListPluginPackagesInput()) }.getOrNull()
        }
    val sources = catalog?.projectSources().orEmpty()
    val source = sources.find { it.key == mode }?.takeIf { creating }
    // The first enabled instance unless the owner picks another one.
    val instance =
        source?.instances?.let { instances ->
            instances.find { it.id == instanceChoice } ?: instances.firstOrNull()
        }
    val importing = source != null
    fun currentSettings() = form.copy(baseBranch = baseBranch)
    Editor(
        if (saving.id.isEmpty()) "Ajouter un projet" else "Modifier le projet",
        state.busy,
        saveError
            ?: if (!state.busy && saving.id.isBlank() && saving.pendingCreation) {
                "Sauvegarde du projet non confirmée. Réessayez pour retrouver le même projet. ${state.error.orEmpty()}"
                    .trim()
            } else {
                state.error
            },
        close,
        save = {
            vm.perform {
                saveError = null
                try {
                    currentSettings()
                } catch (_: IllegalArgumentException) {
                    saveError = "Saisissez un nom de branche de base valide."
                    return@perform
                }
                try {
                    saving.save(
                        api,
                        "/projects",
                        value = { wireJson.encodeToJsonElement(currentSettings()) },
                        createPath = if (importing) "/projects/import" else "/projects",
                        createValue = {
                            val settings = currentSettings()
                            if (source != null && instance != null)
                                body(
                                    "pluginId" to source.entry.id,
                                    "source" to source.source.name,
                                    "instance" to instance.id,
                                    "id" to item,
                                    "name" to form.name,
                                    "description" to form.description,
                                    "baseBranch" to settings.baseBranch,
                                )
                            else wireJson.encodeToJsonElement(settings)
                        },
                        request = { method, route, payload ->
                            if (route == "/projects/import")
                                wireJson.encodeToJsonElement(
                                    api.importProject(
                                            wireJson.decodeFromJsonElement<ImportProjectInput>(
                                                payload
                                            )
                                        )
                                        .also {
                                            Analytics.track(
                                                "project_created",
                                                mapOf("source" to "plugin"),
                                            )
                                        }
                                )
                            else {
                                val saved =
                                    if (method == "PUT")
                                        api.replaceProject(
                                                ReplaceProjectInput(
                                                    saving.id,
                                                    revision,
                                                    currentSettings(),
                                                )
                                            )
                                            .also { Analytics.track("project_updated") }
                                    else {
                                        val original = JsonObject(payload.jsonObject - "creationId")
                                        api.createProject(
                                                CreateProjectInput(
                                                    creationId =
                                                        payload.jsonObject["creationId"]
                                                            ?.jsonPrimitive
                                                            ?.content,
                                                    settings =
                                                        wireJson.decodeFromJsonElement<
                                                            ProjectSettings
                                                        >(
                                                            original
                                                        ),
                                                )
                                            )
                                            .also {
                                                Analytics.track(
                                                    "project_created",
                                                    mapOf("source" to "manual"),
                                                )
                                            }
                                    }
                                revision = saved.revision
                                wireJson.encodeToJsonElement(saved)
                            }
                        },
                        onCreated = {
                            val saved = wireJson.decodeFromJsonElement<Project>(it)
                            revision = saved.revision
                            if (importing) {
                                form =
                                    form.copy(
                                        path = saved.path,
                                        sourceMode = saved.sourceMode,
                                    )
                            }
                        },
                    )
                } catch (error: Exception) {
                    if (saving.id.isNotBlank() && saving.id != initial?.id)
                        saveError =
                            "Projet enregistré, mais les dernières modifications n’ont pas été enregistrées. Réessayez."
                    throw error
                }
                try {
                    refresh()
                } catch (error: Exception) {
                    saveError = "Projet enregistré, mais le rechargement a échoué. Réessayez."
                    throw error
                }
                close()
            }
        },
        valid =
            form.name.isNotBlank() &&
                form.name.length <= 100 &&
                (if (importing) instance != null && item.isNotBlank()
                else form.path.isNotBlank()) &&
                baseBranch.isNotBlank(),
    ) {
        if (creating) {
            val editable = !state.busy && !saving.pendingCreation
            // Plugins with project sources (e.g. GitHub) import from their enabled instances.
            if (sources.isNotEmpty())
                Choice(
                    "Ajouter depuis",
                    mode,
                    listOf("local" to "Dossier sur le serveur") +
                        sources.map { it.key to it.label },
                    enabled = editable,
                ) {
                    if (it != mode) item = ""
                    mode = it
                }
            if (source != null && instance != null) {
                if (source.instances.size > 1)
                    Choice(
                        source.entry.manifest?.noun() ?: "Instance",
                        instance.id,
                        source.instances.map { it.id to it.name },
                        enabled = editable,
                    ) {
                        if (it != instance.id) item = ""
                        instanceChoice = it
                    }
                PluginProjectPicker(vm.api, source, instance.id, item, editable) {
                    item = it.id
                    form =
                        form.copy(
                            name = (it.projectName?.ifBlank { null } ?: it.name).take(100),
                            description = it.description.take(500),
                        )
                    if (it.defaultBranch.isNotBlank()) baseBranch = it.defaultBranch
                }
            }
        }
        Field("Nom", form.name, { form = form.copy(name = it) }, enabled = !state.busy)
        Field(
            "Description",
            form.description,
            { form = form.copy(description = it) },
            lines = 3,
            enabled = !state.busy,
        )
        if (!importing) {
            Choice(
                "Démarrer depuis",
                form.sourceMode,
                listOf(
                    "remote" to "Dernière branche distante",
                    "local" to "Instantané de la branche locale",
                ),
                enabled = !state.busy,
            ) {
                form = form.copy(sourceMode = it)
            }
            Text(
                if (form.sourceMode == "remote")
                    "Une copie fraîche de la branche distante ; les fichiers locaux restent intacts."
                else "Utilise les fichiers commités de la branche locale.",
                style = MaterialTheme.typography.bodySmall,
            )
            Field(
                "Chemin sur le serveur",
                form.path,
                { form = form.copy(path = it) },
                enabled = !state.busy,
                keyboardOptions = InputKeyboards.Literal,
            )
        }
        Field(
            "Branche de base",
            baseBranch,
            {
                baseBranch = it
                saveError = null
            },
            enabled = !state.busy,
            keyboardOptions = InputKeyboards.Literal,
        )
    }
}
