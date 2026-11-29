@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleProblem
import build.cairn.contracts.HookRuleTrigger
import build.cairn.contracts.RuleCatalogHook
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

internal fun rulePeopleSource(hook: RuleCatalogHook?, definition: JsonObject): RuleResourceSource? {
    val pluginId = hook?.pluginId ?: return null
    val field =
        hook.resourceFields.firstOrNull {
            it.resourceType.contains("person", true) ||
                it.resourceType.contains("user", true) ||
                it.path.contains("author", true) ||
                it.path.contains("sender", true)
        } ?: return null
    return RuleResourceSource(
        pluginId,
        definition.obj("trigger").text("instanceId"),
        field.resourceType,
        definition.text("executionAgentId"),
    )
}

/**
 * A new rule's definition, and whether a plugin page settled the event it starts from. Otherwise
 * the canvas shows an empty starting node until the person picks one.
 */
private fun emptyRuleDefinition(
    catalog: HookRuleCatalog,
    agent: String,
    instance: String,
): Pair<JsonObject, Boolean> {
    val availableHooks =
        if (agent.isNotBlank()) catalog.hooks.filter { agent in it.agentIds } else catalog.hooks
    val requested = availableHooks.firstOrNull {
        wireJson.encodeToJsonElement(it.trigger).text("instanceId") == instance &&
            instance.isNotBlank()
    }
    val hook =
        requested
            ?: availableHooks.firstOrNull {
                wireJson.encodeToJsonElement(it.trigger).text("type") == "plugin"
            }
            ?: availableHooks.firstOrNull()
    val chosen =
        if (agent.isNotBlank() && (hook == null || agent in hook.agentIds)) agent
        else hook?.agentIds?.firstOrNull() ?: catalog.agents.firstOrNull()?.agentId.orEmpty()
    return ruleObject(
        "name" to JsonPrimitive(""),
        "description" to JsonPrimitive(""),
        "trigger" to
            (hook?.let { wireJson.encodeToJsonElement(it.trigger) }
                ?: ruleObject(
                    "type" to JsonPrimitive("cairn"),
                    "hook" to JsonPrimitive("replyReady"),
                )),
        "executionAgentId" to JsonPrimitive(chosen),
        "steps" to JsonArray(emptyList()),
        "limits" to wireJson.encodeToJsonElement(catalog.limits.defaultLimits),
    ) to (requested != null)
}

/** The node a problem belongs to: the deepest step its path goes through. */
internal fun ruleProblemNode(definition: JsonObject, path: String): String? {
    if (!path.startsWith("/steps/")) return null
    var found: String? = null
    var current = ""
    var container = ""
    for (part in path.split("/").drop(1)) {
        current += "/$part"
        // Only an index into a list of steps is a node: one into a condition group is not.
        if (
            part.all(Char::isDigit) &&
                container in listOf("steps", "then", "otherwise", "body") &&
                definition.at(current) is JsonObject
        )
            found = current
        container = part
    }
    return found
}

@Composable
fun RuleEditorScreen(
    vm: CairnViewModel,
    state: Workspace,
    ruleId: String,
    agentFilter: String = "",
    instanceFilter: String = "",
    saved: (String) -> Unit,
    back: () -> Unit,
) {
    val cacheScope = "${vm.api.cacheScope}:${state.session.account?.id.orEmpty()}"
    val draftSession =
        rememberSaveable(cacheScope, ruleId) { java.util.UUID.randomUUID().toString() }
    val retained =
        rememberSaveable(
            cacheScope,
            ruleId,
            draftSession,
            saver = vm.ruleDrafts.saver(cacheScope, draftSession),
        ) {
            vm.ruleDrafts.fresh(cacheScope, draftSession)
        }
    LaunchedEffect(cacheScope) { withContext(Dispatchers.IO) { vm.ruleDrafts.sweep() } }
    var draft by retained.draft
    var original by retained.original
    var revision by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    var clockFieldsGeneration by rememberSaveable(cacheScope, ruleId) { mutableIntStateOf(0) }
    var loadedVersion by rememberSaveable(cacheScope, ruleId) { mutableIntStateOf(0) }
    var conflict by remember(cacheScope, ruleId) { mutableStateOf<JsonObject?>(null) }
    var comparingConflict by remember { mutableStateOf(false) }
    var recoveredRuleId by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    var creationDefinition by retained.creation
    val targetRuleId = ruleId.ifBlank { recoveredRuleId }
    val creationId = rememberSaveable(cacheScope, ruleId) { java.util.UUID.randomUUID().toString() }
    var selected by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    // A new rule starts from an empty node: nothing listens until the person picks an event.
    var triggerChosen by
        rememberSaveable(cacheScope, ruleId) { mutableStateOf(ruleId.isNotBlank()) }
    // Whose rights a new rule uses is the person's choice, or the agent page's that opened it.
    var agentChosen by rememberSaveable(cacheScope, ruleId) { mutableStateOf(ruleId.isNotBlank()) }
    var picker by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    // The clock was just chosen: its schedule is asked for once whose rights are settled.
    var scheduleNext by rememberSaveable(cacheScope, ruleId) { mutableStateOf(false) }
    var eventQuery by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    var attempted by rememberSaveable(cacheScope, ruleId) { mutableStateOf(false) }
    var attention by remember { mutableStateOf<String?>(null) }
    var attentionCount by remember { mutableIntStateOf(0) }
    var nudge by remember { mutableStateOf("") }
    var nudgeCount by remember { mutableIntStateOf(0) }
    val nameFocus = remember { FocusRequester() }
    // A rule just created, whose page opens once three stones settle. Saved, so a rotation
    // during that moment still opens it.
    var opening by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    val still = rememberReducedMotion()
    var catalog by remember(cacheScope) { mutableStateOf<HookRuleCatalog?>(null) }
    var loading by remember { mutableStateOf(true) }
    var checking by remember { mutableStateOf(false) }
    var checked by remember { mutableStateOf(false) }
    var validationError by remember { mutableStateOf("") }
    var validationAttempt by remember { mutableIntStateOf(0) }
    var saving by remember { mutableStateOf(false) }
    var canEdit by remember { mutableStateOf(true) }
    var problems by remember { mutableStateOf<List<HookRuleProblem>>(emptyList()) }
    var warnings by remember { mutableStateOf<List<String>>(emptyList()) }
    var error by remember { mutableStateOf("") }
    var discard by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val definition =
        remember(draft) {
            if (draft.isBlank()) null else wireJson.parseToJsonElement(draft).jsonObject
        }
    val localJsonProblems = definition?.let(::ruleJsonDraftProblems).orEmpty()
    val dirty = draft.isNotBlank() && draft != original
    fun leave() {
        if (dirty) discard = true
        else {
            vm.ruleDrafts.discard(cacheScope, draftSession, retained)
            back()
        }
    }
    BackHandler { leave() }
    LaunchedEffect(ruleId, cacheScope) {
        loading = true
        try {
            val loaded: HookRuleCatalog = vm.api.get("/hook-rules/catalog")
            catalog = loaded
            val rule: JsonObject? =
                if (targetRuleId.isBlank()) null
                else vm.api.get("/hook-rules/${segment(targetRuleId)}")
            if (rule == null && loaded.agents.isEmpty()) {
                error =
                    "Un accès à un agent est nécessaire pour créer une règle. Demandez-le au propriétaire."
                return@LaunchedEffect
            }
            canEdit = rule == null || rule.allowed("edit")
            if (draft.isBlank()) {
                val fresh =
                    if (rule == null) emptyRuleDefinition(loaded, agentFilter, instanceFilter)
                    else null
                draft = (rule?.obj("definition") ?: fresh!!.first).toString()
                triggerChosen = rule != null || fresh!!.second
                agentChosen =
                    rule != null ||
                        agentFilter.isNotBlank() &&
                            JsonPrimitive(agentFilter) ==
                                wireJson.parseToJsonElement(draft).jsonObject["executionAgentId"]
                // A plugin page settles the event, not whose rights: ask when there is a choice.
                val holders =
                    loaded.hooks
                        .firstOrNull {
                            triggerKey(wireJson.encodeToJsonElement(it.trigger)) ==
                                triggerKey(wireJson.parseToJsonElement(draft).jsonObject["trigger"])
                        }
                        ?.agentIds
                        ?.size ?: 0
                if (rule == null && triggerChosen && !agentChosen && holders > 1) picker = "agent"
                original = draft
                revision = rule?.text("revision").orEmpty()
                loadedVersion = rule?.text("version")?.toIntOrNull() ?: 0
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = e.message.orEmpty()
        } finally {
            loading = false
        }
    }
    LaunchedEffect(draft, loading, validationAttempt, triggerChosen) {
        checked = false
        validationError = ""
        if (loading || definition == null || !canEdit || !triggerChosen) return@LaunchedEffect
        checking = true
        if (localJsonProblems.isNotEmpty()) {
            problems = localJsonProblems
            warnings = emptyList()
            checked = true
            checking = false
            return@LaunchedEffect
        }
        delay(350)
        try {
            val result: JsonObject =
                vm.api.send(
                    "POST",
                    "/hook-rules/validate",
                    ruleObject(
                        "definition" to definition,
                        "ruleId" to ruleId.takeIf { it.isNotBlank() }?.let(::JsonPrimitive),
                    ),
                )
            problems =
                result.list("problems").map { wireJson.decodeFromJsonElement<HookRuleProblem>(it) }
            warnings = result.list("warnings").map { it.text("message") }
            checked = true
            checking = false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            checking = false
            validationError = e.message.orEmpty().ifBlank { "La vérification n’a pas abouti." }
        }
    }
    fun update(next: JsonElement) {
        if (!canEdit) return
        draft = next.toString()
        checked = false
    }
    fun save() {
        if (
            definition == null ||
                saving ||
                !checked ||
                problems.isNotEmpty() ||
                localJsonProblems.isNotEmpty() ||
                !canEdit
        )
            return
        val submittedDraft = draft
        val submittedDefinition = wireJson.parseToJsonElement(submittedDraft).jsonObject
        saving = true
        error = ""
        scope.launch {
            try {
                suspend fun persist(): JsonObject =
                    if (targetRuleId.isBlank()) {
                        if (creationDefinition.isBlank()) creationDefinition = submittedDraft
                        try {
                            vm.api.send(
                                "POST",
                                "/hook-rules",
                                ruleObject(
                                    "creationId" to JsonPrimitive(creationId),
                                    "definition" to wireJson.parseToJsonElement(creationDefinition),
                                    "enabled" to JsonPrimitive(true),
                                ),
                            )
                        } catch (cause: ApiException) {
                            if (cause.status in 400..499 && cause.status != 408)
                                creationDefinition = ""
                            throw cause
                        }
                    } else
                        vm.api.send(
                            "PUT",
                            "/hook-rules/${segment(targetRuleId)}",
                            ruleObject(
                                "ruleId" to JsonPrimitive(targetRuleId),
                                "revision" to JsonPrimitive(revision),
                                "definition" to submittedDefinition,
                            ),
                        )
                val result =
                    try {
                        persist()
                    } catch (cause: ApiException) {
                        if (cause.status != 409 || targetRuleId.isBlank()) throw cause
                        val latest: JsonObject = vm.api.get("/hook-rules/${segment(targetRuleId)}")
                        if (
                            sameRuleDefinition(
                                latest.obj("definition").orEmpty(),
                                submittedDefinition,
                            )
                        ) {
                            latest
                        } else {
                            if (!latest.allowed("edit")) {
                                canEdit = false
                                selected = ""
                                error =
                                    "Vous ne pouvez plus modifier cette règle. Votre brouillon est conservé."
                                return@launch
                            }
                            if (latest.text("version").toIntOrNull() != loadedVersion) {
                                conflict = latest
                                return@launch
                            }
                            revision = latest.text("revision")
                            persist()
                        }
                    }
                check(
                    result.text("id").isNotBlank() &&
                        result.obj("definition") != null &&
                        result.obj("allowed")?.get("edit").flag() != null
                ) {
                    "La réponse de sauvegarde est incomplète. Votre brouillon est conservé ; réessayez."
                }
                if (
                    !sameRuleDefinition(
                        result.obj("definition").orEmpty(),
                        wireJson.parseToJsonElement(draft).jsonObject,
                    )
                ) {
                    recoveredRuleId = result.text("id")
                    revision = result.text("revision")
                    loadedVersion = result.text("version").toIntOrNull() ?: 0
                    canEdit = result.allowed("edit")
                    conflict = if (canEdit) result else null
                    error =
                        "La sauvegarde a réussi. Vos dernières modifications sont conservées ; enregistrez-les dans la version suivante."
                    return@launch
                }
                original = draft
                val created = targetRuleId.isBlank()
                // Known from now on, with its revision: leaving or rotating during the
                // celebration never creates it twice nor loses its version.
                recoveredRuleId = result.text("id")
                revision = result.text("revision")
                loadedVersion = result.text("version").toIntOrNull() ?: 0
                vm.notify(if (created) "Règle créée" else "Nouvelle version enregistrée")
                if (created) {
                    opening = result.text("id")
                    return@launch
                }
                vm.ruleDrafts.discard(cacheScope, draftSession, retained)
                saved(result.text("id"))
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                error = e.message.orEmpty()
            } finally {
                saving = false
            }
        }
    }
    LaunchedEffect(opening) {
        if (opening.isBlank()) return@LaunchedEffect
        delay(if (still) 300 else 1100)
        vm.ruleDrafts.discard(cacheScope, draftSession, retained)
        saved(opening)
    }
    val showProblems = targetRuleId.isNotBlank() || attempted
    val ready =
        triggerChosen &&
            canEdit &&
            checked &&
            problems.isEmpty() &&
            localJsonProblems.isEmpty() &&
            !saving &&
            !loading &&
            conflict == null &&
            definition?.text("name")?.isNotBlank() == true
    LaunchedEffect(nudgeCount) {
        if (nudge.isBlank()) return@LaunchedEffect
        delay(3200)
        nudge = ""
    }
    // Attention lasts as long as it draws the eye, as on the web: a step later inserted
    // where the pointed one was never shakes.
    LaunchedEffect(attentionCount) {
        if (attention == null) return@LaunchedEffect
        delay(1600)
        attention = null
    }
    fun say(message: String, at: String? = null) {
        // TalkBack announces a live region only when its text changes: the same message said
        // again differs by an invisible space, so it is read again.
        nudge = if (nudge == message) "$message\u200B" else message
        nudgeCount++
        attention = at
        if (at != null) attentionCount++
    }
    // Saving too early explains what is missing and points at it, instead of refusing silently.
    fun attemptSave(hookTitle: String?) {
        if (definition == null || saving || loading || conflict != null || !canEdit) return
        attempted = true
        if (!triggerChosen)
            return say("Commencez par choisir ce qui déclenche la règle.", "trigger")
        if (definition.text("name").isBlank() && hookTitle != null) {
            update(definition.patch("name" to JsonPrimitive(hookTitle.take(100))))
            return say("Nommée d’après son événement. Vérifiez-le, puis enregistrez.")
        }
        if (ready) return save()
        if (checking || !checked)
            return say(
                if (validationError.isNotBlank()) "La vérification a échoué. Réessayez-la."
                else "Vérification de la règle…"
            )
        val first = localJsonProblems.firstOrNull() ?: problems.firstOrNull()
        if (first == null) return say("Cette règle ne peut pas encore être enregistrée.")
        // The name is above the canvas and limits sit in the settings: each opens where it
        // is fixed.
        if (first.path.startsWith("/name")) runCatching { nameFocus.requestFocus() }
        else if (first.path.startsWith("/limits") || first.path.startsWith("/description"))
            picker = "settings"
        else if (
            first.path.startsWith("/trigger") && definition.obj("trigger").text("type") == "clock"
        )
            picker = "schedule"
        say(
            first.message,
            if (first.path.startsWith("/trigger") || first.path.startsWith("/executionAgentId"))
                "trigger"
            else ruleProblemNode(definition, first.path),
        )
    }
    val currentCatalog = catalog
    val hook =
        if (definition == null || currentCatalog == null) null
        else
            currentCatalog.hooks.firstOrNull {
                triggerKey(wireJson.encodeToJsonElement(it.trigger)) ==
                    triggerKey(definition.obj("trigger"))
            }
    val triggerType = definition?.obj("trigger").text("type")
    Box(Modifier.fillMaxSize().testTag("rule-editor")) {
        // While the new rule's page opens, the editor behind the stones is out of reach of
        // assistive technologies and keys too: saving it again would add a version.
        Column(
            Modifier.fillMaxSize()
                .then(if (opening.isNotBlank()) Modifier.clearAndSetSemantics {} else Modifier)
        ) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
            ) {
                TextButton(onClick = ::leave) { Text("‹ Règles") }
                Spacer(Modifier.weight(1f))
                if (triggerChosen && canEdit)
                    Text(
                        if (validationError.isNotEmpty()) "Vérification impossible"
                        else if (checking || !checked) "Vérification…"
                        else if (problems.isEmpty()) "● Prête"
                        else if (showProblems) "${problems.size} à corriger" else "Brouillon",
                        color =
                            if (checked && problems.isNotEmpty() && showProblems)
                                MaterialTheme.colorScheme.error
                            else MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.labelMedium,
                    )
                IconButton(onClick = { picker = "settings" }, enabled = definition != null) {
                    Icon(CairnIcons.Tune, "Limites et description")
                }
                Button(
                    onClick = { attemptSave(hook?.let(::ruleHookTitle)) },
                    enabled =
                        canEdit && opening.isBlank() && !saving && !loading && definition != null,
                    colors =
                        if (ready) ButtonDefaults.buttonColors()
                        else
                            ButtonDefaults.buttonColors(
                                containerColor =
                                    MaterialTheme.colorScheme.primary.copy(alpha = 0.45f)
                            ),
                    // Assistive technologies hear that the rule is incomplete, and activating the
                    // button still explains what is missing.
                    modifier =
                        Modifier.semantics { if (!ready) stateDescription = "Règle incomplète" },
                ) {
                    Text(
                        if (saving) "Enregistrement…"
                        else if (targetRuleId.isBlank()) "Créer" else "Enregistrer"
                    )
                }
            }
            if (definition != null)
                Box(
                    Modifier.padding(horizontal = 16.dp)
                        .padding(bottom = 8.dp)
                        .focusRequester(nameFocus)
                ) {
                    Field(
                        "Nom de la règle",
                        definition.text("name"),
                        { update(definition.patch("name" to JsonPrimitive(it))) },
                        enabled = canEdit,
                    )
                }
            HorizontalDivider()
            if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (error.isNotBlank())
                Text(error, Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
            if (retained.problem.value.isNotBlank()) {
                Text(
                    retained.problem.value,
                    Modifier.padding(16.dp),
                    color = MaterialTheme.colorScheme.error,
                )
                CopyButton("Copier le brouillon", draft, sensitive = true)
            }
            if (!canEdit) {
                Text(
                    "Seul le créateur peut modifier cette règle. Dupliquez-la pour en créer une à vous.",
                    Modifier.padding(16.dp),
                    color = MaterialTheme.colorScheme.error,
                )
                CopyButton("Copier le brouillon", draft, sensitive = true)
            }
            if (validationError.isNotEmpty())
                Row(
                    Modifier.padding(horizontal = 16.dp),
                    verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                ) {
                    Text(
                        validationError,
                        Modifier.weight(1f),
                        color = MaterialTheme.colorScheme.error,
                    )
                    TextButton(onClick = { validationAttempt++ }) {
                        Text("Réessayer la vérification")
                    }
                }
            conflict?.let { latest ->
                Column(
                    Modifier.heightIn(max = 300.dp)
                        .verticalScroll(rememberScrollState())
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        "La version ${latest.text("version")} a été enregistrée pendant votre modification. Votre brouillon est conservé."
                    )
                    TextButton(onClick = { comparingConflict = !comparingConflict }) {
                        Text("Voir la version enregistrée")
                    }
                    if (comparingConflict)
                        RuleFlowTree(
                            latest.obj("definition").list("steps"),
                            "/steps",
                            catalog,
                            { ruleAgentName(state, it) },
                        )
                    TextButton(
                        onClick = {
                            draft = latest.obj("definition").toString()
                            original = draft
                            revision = latest.text("revision")
                            loadedVersion = latest.text("version").toIntOrNull() ?: 0
                            clockFieldsGeneration++
                            conflict = null
                            selected = ""
                        }
                    ) {
                        Text("Utiliser la version enregistrée")
                    }
                    Button(
                        onClick = {
                            revision = latest.text("revision")
                            loadedVersion = latest.text("version").toIntOrNull() ?: 0
                            conflict = null
                            save()
                        },
                        enabled =
                            checked && problems.isEmpty() && localJsonProblems.isEmpty() && !saving,
                    ) {
                        Text("Enregistrer mon brouillon à la suite")
                    }
                }
            }
            if (triggerChosen)
                warnings.forEach { warning ->
                    Text(
                        warning,
                        Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                        color = MaterialTheme.colorScheme.tertiary,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            if (definition != null && currentCatalog != null) {
                val general =
                    if (showProblems) problems.filter { !it.path.startsWith("/steps/") }
                    else emptyList()
                val triggerProblems = general.filter {
                    it.path.startsWith("/trigger") || it.path.startsWith("/executionAgentId")
                }
                general
                    .filter { it !in triggerProblems }
                    .forEach { problem ->
                        Text(
                            problem.message,
                            Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                RuleFlowTree(
                    definition.list("steps"),
                    "/steps",
                    currentCatalog,
                    { ruleAgentName(state, it) },
                    selected,
                    // No step is built against an event nobody chose yet.
                    canEdit && triggerChosen,
                    problems =
                        if (showProblems) problems.filter { it.path.startsWith("/steps") }
                        else emptyList(),
                    executionAgentId = definition.text("executionAgentId"),
                    select = { selected = it },
                    insert = { container, index, kind ->
                        update(
                            definition.inserted(
                                container,
                                index,
                                newRuleStep(definition, kind, currentCatalog),
                            )
                        )
                        selected = "$container/$index"
                    },
                    remove = { removing = it },
                    move = { path, offset ->
                        update(definition.moved(path, offset))
                        selected = ""
                    },
                    attention = attention,
                    attentionCount = attentionCount,
                    fill = true,
                    modifier = Modifier.weight(1f),
                    start = {
                        RuleStartNode(
                            chosen = triggerChosen,
                            hook = hook.takeIf { triggerChosen },
                            // An event no longer offered: a plugin's says so, Cairn's keep
                            // their title; the clock says when it rings.
                            fallback =
                                describeTrigger(definition["trigger"], currentCatalog).second.let {
                                    when (triggerType) {
                                        "plugin" -> "$it (plus disponible)"
                                        "clock" -> "Horloge"
                                        else -> it
                                    }
                                },
                            fallbackSource =
                                when (triggerType) {
                                    "plugin" ->
                                        describeTrigger(definition["trigger"], currentCatalog).first
                                    "clock" ->
                                        describeTrigger(definition["trigger"], currentCatalog)
                                            .second
                                    else -> "Cairn"
                                },
                            agentId = definition.text("executionAgentId"),
                            agentName = ruleAgentName(state, definition.text("executionAgentId")),
                            problems = triggerProblems.map { it.message },
                            attention = attention == "trigger",
                            attentionCount = attentionCount,
                            enabled = canEdit,
                            chooseEvent = { picker = "event" },
                            chooseAgent = { picker = "agent" },
                            schedule = { picker = "schedule" }.takeIf { triggerType == "clock" },
                        )
                    },
                )
            }
        }
        RuleNudge(nudge, Modifier.align(androidx.compose.ui.Alignment.BottomCenter))
        if (opening.isNotBlank()) RuleCelebration()
    }
    if (definition != null && currentCatalog != null) {
        val node = definition.at(selected) as? JsonObject
        if (selected.isNotBlank() && node != null && canEdit)
            ModalBottomSheet(
                onDismissRequest = { selected = "" },
                sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            ) {
                val source = rulePeopleSource(hook, definition)
                Column(
                    Modifier.fillMaxWidth()
                        .fillMaxHeight(0.92f)
                        .verticalScroll(rememberScrollState())
                        .imePadding()
                        .padding(horizontal = 20.dp)
                        .padding(bottom = 28.dp)
                ) {
                    RuleStepPanel(
                        vm,
                        state,
                        node,
                        currentCatalog,
                        definition.text("executionAgentId"),
                        ruleVariablesAt(definition, selected, currentCatalog),
                        source,
                        { update(definition.with(selected, it)) },
                    )
                    // The step being edited shows its own problems: it is the person's focus.
                    problemsUnder(problems, selected).forEach {
                        Text(
                            it.message,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.padding(top = 8.dp),
                        )
                    }
                    Button(
                        onClick = { selected = "" },
                        modifier = Modifier.fillMaxWidth().padding(top = 16.dp),
                    ) {
                        Text("Terminer cette étape")
                    }
                }
            }
        if (picker == "event")
            RuleEventPicker(
                currentCatalog,
                current = triggerKey(definition.obj("trigger")).takeIf { triggerChosen },
                query = eventQuery,
                onQuery = { eventQuery = it },
                dismiss = { picker = "" },
            ) { next ->
                val kept = definition.text("executionAgentId") in next.agentIds
                val agent =
                    if (kept) definition.text("executionAgentId")
                    else next.agentIds.firstOrNull().orEmpty()
                // The event already chosen keeps its own settings, such as the Clock's schedule.
                val nextTrigger = wireJson.encodeToJsonElement(next.trigger)
                val same =
                    triggerChosen &&
                        triggerKey(nextTrigger) == triggerKey(definition.obj("trigger"))
                update(
                    definition.patch(
                        "trigger" to
                            (if (same) definition.obj("trigger") ?: nextTrigger else nextTrigger),
                        "executionAgentId" to JsonPrimitive(agent),
                    )
                )
                triggerChosen = true
                eventQuery = ""
                // Ask whose rights when nobody chose them yet, or the event changed them, and
                // there is a real choice; then, for the clock, when it rings.
                val clock = nextTrigger.text("type") == "clock"
                val asking = (!kept || !agentChosen) && next.agentIds.size > 1
                // Pending only while the agent sheet is open: the schedule follows it.
                scheduleNext = asking && clock
                picker = if (asking) "agent" else if (clock) "schedule" else ""
            }
        if (picker == "agent")
            RuleAgentPicker(
                currentCatalog,
                hook,
                current = definition.text("executionAgentId"),
                agentName = { ruleAgentName(state, it) },
                dismiss = {
                    picker = ""
                    scheduleNext = false
                },
            ) {
                update(definition.patch("executionAgentId" to JsonPrimitive(it)))
                agentChosen = true
                picker = if (scheduleNext) "schedule" else ""
                scheduleNext = false
            }
        val clock = definition.obj("trigger")?.takeIf { it.text("type") == "clock" }
        if (picker == "schedule" && clock != null)
            ModalBottomSheet(onDismissRequest = { picker = "" }) {
                Column(
                    Modifier.fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .imePadding()
                        .padding(horizontal = 20.dp)
                        .padding(bottom = 28.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Text(
                        "Quand s’exécute-t-elle ?",
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                    )
                    // Reset when a saved version replaces the draft.
                    key(original, clockFieldsGeneration) {
                        ClockScheduleFields(
                            wireJson.decodeFromJsonElement<HookRuleTrigger.C>(clock),
                            vm.api,
                        ) {
                            update(
                                definition.patch(
                                    "trigger" to wireJson.encodeToJsonElement<HookRuleTrigger>(it)
                                )
                            )
                        }
                    }
                    // Shown here too: the sheet covers the start node and the nudge.
                    if (showProblems)
                        problems
                            .filter { it.path.startsWith("/trigger") }
                            .forEach { problem ->
                                Text(
                                    problem.message,
                                    color = MaterialTheme.colorScheme.error,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                    TextButton(
                        onClick = { picker = "" },
                        Modifier.align(androidx.compose.ui.Alignment.End),
                    ) {
                        Text("Terminé")
                    }
                }
            }
        if (picker == "settings")
            ModalBottomSheet(onDismissRequest = { picker = "" }) {
                Column(
                    Modifier.fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .imePadding()
                        .padding(horizontal = 20.dp)
                        .padding(bottom = 28.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Text(
                        "Limites et description",
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                    )
                    Field(
                        "Description (facultative)",
                        definition.text("description"),
                        { update(definition.patch("description" to JsonPrimitive(it))) },
                        lines = 2,
                        enabled = canEdit,
                    )
                    val limits = definition.obj("limits").orEmpty()
                    for ((key, label) in
                        listOf(
                            "triggeringsPerHour" to "Déclenchements par heure",
                            "conversationsPerHour" to
                                "Conversations démarrées ou orientées par heure",
                        )) {
                        Field(
                            label,
                            limits.text(key),
                            {
                                update(
                                    definition.patch(
                                        "limits" to
                                            limits.patch(
                                                key to
                                                    (it.toLongOrNull()?.let(::JsonPrimitive)
                                                        ?: JsonPrimitive(it))
                                            )
                                    )
                                )
                            },
                            enabled = canEdit,
                        )
                    }
                    Text(
                        "Au dépassement, la règle s’arrête et son créateur est prévenu. Les déclenchements déjà comptés peuvent finir.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    // Shown here too: the sheet covers the list above the canvas and the nudge.
                    if (showProblems)
                        problems
                            .filter {
                                it.path.startsWith("/limits") || it.path.startsWith("/description")
                            }
                            .forEach { problem ->
                                Text(
                                    problem.message,
                                    color = MaterialTheme.colorScheme.error,
                                    style = MaterialTheme.typography.bodySmall,
                                )
                            }
                }
            }
    }
    if (discard)
        AlertDialog(
            onDismissRequest = { discard = false },
            title = { Text("Quitter sans enregistrer ?") },
            text = { Text("Les changements de cette règle seront perdus.") },
            confirmButton = {
                TextButton(
                    onClick = {
                        discard = false
                        vm.ruleDrafts.discard(cacheScope, draftSession, retained)
                        back()
                    }
                ) {
                    Text("Quitter")
                }
            },
            dismissButton = {
                TextButton(onClick = { discard = false }) { Text("Continuer à modifier") }
            },
        )
    if (removing != null && definition != null)
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text("Supprimer cette étape ?") },
            text = { Text("Les chemins qu’elle contient seront aussi supprimés.") },
            confirmButton = {
                TextButton(
                    onClick = {
                        update(definition.with(removing!!, null))
                        selected = ""
                        removing = null
                    }
                ) {
                    Text("Supprimer")
                }
            },
            dismissButton = { TextButton(onClick = { removing = null }) { Text("Annuler") } },
        )
}
