@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
)

package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleProblem
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

private val formatted = Json { prettyPrint = true }

private fun JsonElement.hasLossyNumber(): Boolean =
    when (this) {
        is JsonObject -> values.any { it.hasLossyNumber() }
        is JsonArray -> any { it.hasLossyNumber() }
        is JsonPrimitive ->
            !isString &&
                doubleOrNull?.let {
                    kotlin.math.abs(it) > 9007199254740991.0 ||
                        (longOrNull == null && it % 1.0 == 0.0)
                } == true
    }

private val prototypeKey = Regex("""([{,]\s*)"__proto__":""")

private fun wrapRule(json: String): String =
    "return rule(" + prototypeKey.replace(json) { it.groupValues[1] + "[\"__proto__\"]:" } + ")"

internal data class RuleSource(val text: String, val problem: String? = null)

internal fun ruleSource(definition: JsonObject): RuleSource {
    val source = definition.text("code")
    if (source.isNotEmpty()) return RuleSource(source)
    if (definition.hasLossyNumber())
        return RuleSource(
            definition.toString(),
            "JavaScript risque de modifier un nombre ou son type CEL. Utilisez l’API pour conserver les valeurs et les types d’origine.",
        )

    fun fits(code: String): Boolean =
        code.toByteArray().size <= 320_000 &&
            JsonObject(definition + ("code" to JsonPrimitive(code)))
                .toString()
                .toByteArray()
                .size <= 524_288

    val pretty = wrapRule(formatted.encodeToString(JsonObject.serializer(), definition))
    if (fits(pretty)) return RuleSource(pretty)

    val json = definition.toString()
    val compact = wrapRule(json)
    if (fits(compact)) return RuleSource(compact)

    return RuleSource(
        json,
        "Cette règle est trop volumineuse pour être convertie en JavaScript. Modifiez la définition d’origine avec l’API.",
    )
}

internal fun displayRuleSource(definition: JsonObject): String {
    val (text, problem) = ruleSource(definition)
    return if (problem == null) text else "$problem\n\n$text"
}

@Composable
internal fun SavedRuleSource(definition: JsonObject) {
    RuleSourceView(displayRuleSource(definition))
    if (definition.text("code").isBlank()) return

    var expanded by remember(definition) { mutableStateOf(false) }
    TextButton(onClick = { expanded = !expanded }) {
        Text(
            if (definition.obj("handler") != null) "Paramètres enregistrés"
            else if (expanded) "Masquer la règle compilée" else "Voir la règle compilée enregistrée"
        )
    }
    if (expanded) {
        RuleSourceView(remember(definition) { compiledSource(definition) })
    }
}

// A 320 KB source fits in a UTF-16 clipboard transaction with headroom.
private const val maxCopyCharacters = 320_000
private const val pageCharacters = 16_000

internal fun compiledSource(definition: JsonObject): String {
    val snapshot = JsonObject(definition - "code")
    val compact = snapshot.toString()
    if (compact.length > pageCharacters) return compact
    val pretty = formatted.encodeToString(JsonObject.serializer(), snapshot)
    return if (pretty.length <= pageCharacters) pretty else compact
}

internal fun ruleTextPages(source: String): List<String> {
    if (source.length <= pageCharacters) return listOf(source)
    return buildList {
        var start = 0
        while (start < source.length) {
            var end = minOf(start + pageCharacters, source.length)
            if (end < source.length && source[end - 1].isHighSurrogate()) end--
            add(source.substring(start, end))
            start = end
        }
    }
}

@Composable
internal fun RuleSourceView(source: String, syntax: RuleSyntax? = rememberRuleSyntax()) {
    val pages = remember(source) { ruleTextPages(source) }
    var page by remember(source) { mutableIntStateOf(0) }
    // Highlight before paging so comments and strings may span page boundaries.
    val highlighted =
        remember(source, syntax) {
            val text = AnnotatedString(source)
            syntax?.highlight(text) ?: text
        }
    val start = pages.take(page).sumOf { it.length }
    if (pages.size > 1) {
        Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            TextButton(onClick = { page-- }, enabled = page > 0) { Text("Précédent") }
            Text("${page + 1} / ${pages.size}")
            TextButton(onClick = { page++ }, enabled = page < pages.lastIndex) { Text("Suivant") }
        }
    }
    SelectionContainer {
        Text(
            highlighted.subSequence(start, start + pages[page].length),
            Modifier.fillMaxWidth(),
            fontFamily = FontFamily.Monospace,
            style = MaterialTheme.typography.bodySmall,
        )
    }
    if (source.length <= maxCopyCharacters) CopyButton("Copier le code", source, sensitive = true)
    else CopyButton("Copier cette page", pages[page], sensitive = true)
}

internal fun starterCode(catalog: HookRuleCatalog, agent: String, instance: String): String {
    val selected = catalog.agents.firstOrNull { it.agentId == agent }?.agentId
    val requested =
        catalog.hooks.firstOrNull {
            instance.isNotBlank() &&
                wireJson.encodeToJsonElement(it.trigger).text("instanceId") == instance &&
                (selected == null || selected in it.agentIds)
        }
    val agents = requested?.agentIds ?: catalog.agents.map { it.agentId }
    val id = if (agent.isBlank()) agents.singleOrNull().orEmpty() else selected.orEmpty()
    val trigger =
        requested?.let {
            val hook = wireJson.encodeToJsonElement(it.trigger).text("hook")
            "plugin(${JsonPrimitive(instance)}, ${JsonPrimitive(hook)})"
        }
            ?: if (instance.isNotBlank()) """plugin(${JsonPrimitive(instance)}, "")"""
            else """clock("0 9 * * *", "UTC")"""
    val hint = buildString {
        if (id.isBlank()) {
            if (agent.isNotBlank()) appendLine("// L’agent demandé est indisponible.")
            appendLine("// Copiez un identifiant depuis Agents.")
        }
        if (instance.isNotBlank() && requested == null)
            appendLine(
                "// Aucun événement de plugin correspondant. Choisissez un déclencheur dans la référence."
            )
    }
    return hint +
        """
        const agent = ${JsonPrimitive(id)}

        return rule({
          name: "Ma règle",
          trigger: $trigger,
          executionAgentId: agent,
          steps: [
            storeValue("remember", "lastRun", cel("now")),
          ],
        })
    """
            .trimIndent()
}

@Composable
fun RuleEditorScreen(
    vm: CairnViewModel,
    state: Workspace,
    ruleId: String,
    agentFilter: String = "",
    instanceFilter: String = "",
    /** Opens a conversation with the main agent on these words; absent without access to it. */
    ask: ((String) -> Unit)? = null,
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
    val handler = remember(draft) { RuleHandlerDraft.decode(draft) }
    var checkedDraft by remember { mutableStateOf("") }
    var revision by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    var loadedVersion by rememberSaveable(cacheScope, ruleId) { mutableIntStateOf(0) }
    var conflict by remember(cacheScope, ruleId) { mutableStateOf<JsonObject?>(null) }
    var comparingConflict by remember { mutableStateOf(false) }
    var recoveredRuleId by rememberSaveable(cacheScope, ruleId) { mutableStateOf("") }
    val targetRuleId = ruleId.ifBlank { recoveredRuleId }
    val creationId = rememberSaveable(cacheScope, ruleId) { java.util.UUID.randomUUID().toString() }
    var catalog by remember(cacheScope, ruleId) { mutableStateOf<HookRuleCatalog?>(null) }
    var loadAttempt by remember(cacheScope, ruleId) { mutableIntStateOf(0) }
    var loadFailed by remember(cacheScope, ruleId) { mutableStateOf(false) }
    var loading by remember { mutableStateOf(true) }
    var checking by remember { mutableStateOf(false) }
    var checked by remember { mutableStateOf(false) }
    var validationError by remember { mutableStateOf("") }
    var validationAttempt by remember { mutableIntStateOf(0) }
    var saving by remember { mutableStateOf(false) }
    var canEdit by remember(cacheScope, ruleId) { mutableStateOf(false) }
    var problems by remember { mutableStateOf<List<HookRuleProblem>>(emptyList()) }
    var warnings by remember { mutableStateOf<List<String>>(emptyList()) }
    var error by remember { mutableStateOf("") }
    var discard by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    var definition by remember { mutableStateOf<JsonObject?>(null) }
    val dirty = draft != original
    fun leave() {
        if (dirty) discard = true
        else {
            vm.ruleDrafts.discard(cacheScope, draftSession, retained)
            back()
        }
    }
    BackHandler { leave() }
    LaunchedEffect(ruleId, cacheScope, loadAttempt) {
        loading = true
        loadFailed = false
        canEdit = false
        error = ""
        try {
            val loaded: HookRuleCatalog = vm.api.get("/hook-rules/catalog")
            val rule: JsonObject? =
                if (targetRuleId.isBlank()) null
                else vm.api.get("/hook-rules/${segment(targetRuleId)}")
            if (rule == null && loaded.agents.isEmpty()) {
                error =
                    "Un accès à un agent est nécessaire pour créer une règle. Demandez-le au propriétaire."
                return@LaunchedEffect
            }
            if (original.isEmpty()) {
                val source =
                    if (rule == null)
                        RuleSource(
                            RuleHandlerDraft.create(loaded, agentFilter, instanceFilter).encode()
                        )
                    else editorSource(rule.obj("definition")!!)
                if (source.problem != null) {
                    error = source.problem
                    return@LaunchedEffect
                }
                draft = source.text
                original = draft
                revision = rule?.text("revision").orEmpty()
                loadedVersion = rule?.text("version")?.toIntOrNull() ?: 0
            }
            catalog = loaded
            canEdit = rule == null || rule.allowed("edit")
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            loadFailed = true
            error = e.message.orEmpty().ifBlank { "Le chargement a échoué." }
        } finally {
            loading = false
        }
    }

    LaunchedEffect(draft, loading, validationAttempt, targetRuleId, canEdit) {
        checked = false
        checking = false
        definition = null
        problems = emptyList()
        warnings = emptyList()
        validationError = ""
        if (loading || !canEdit || draft.isBlank()) return@LaunchedEffect
        handler?.let(::incompleteSettings)?.let {
            validationError = it
            return@LaunchedEffect
        }
        val source = draft
        checking = true
        delay(450)
        try {
            val result: JsonObject =
                vm.api.send(
                    "POST",
                    "/hook-rules/validate",
                    ruleObject(
                        if (handler == null) "code" to JsonPrimitive(source)
                        else "definition" to handler.definition(),
                        "ruleId" to JsonPrimitive(targetRuleId.ifBlank { creationId }),
                    ),
                )
            if (source != draft) return@LaunchedEffect
            problems =
                result.list("problems").map { wireJson.decodeFromJsonElement<HookRuleProblem>(it) }
            warnings = result.list("warnings").map { it.text("message") }
            if (problems.isEmpty()) {
                val snapshot = result.obj("definition")
                check(
                    snapshot.text("code") == (handler?.body ?: source) &&
                        (snapshot.obj("handler") != null) == (handler != null)
                ) {
                    "Le serveur n’a pas validé ce code."
                }
                definition = snapshot
                checkedDraft = source
                checked = true
            }
            checking = false
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            checking = false
            validationError = e.message.orEmpty().ifBlank { "La vérification n’a pas abouti." }
        }
    }

    // Saving does not change what is tried.
    val valid =
        checked &&
            problems.isEmpty() &&
            checkedDraft == draft &&
            canEdit &&
            catalog != null &&
            !loading
    val ready = valid && !saving
    fun save() {
        val submittedDefinition = definition ?: return
        if (!ready || checkedDraft != draft || saving) return
        val submittedDraft = draft
        saving = true
        error = ""
        scope.launch {
            try {
                suspend fun persist(): JsonObject =
                    if (targetRuleId.isBlank())
                        vm.api
                            .send<JsonObject>(
                                "POST",
                                "/hook-rules",
                                ruleObject(
                                    "creationId" to JsonPrimitive(creationId),
                                    "definition" to submittedDefinition,
                                    "enabled" to JsonPrimitive(true),
                                ),
                            )
                            .also {
                                Analytics.track(
                                    "rule_created",
                                    mapOf(
                                        "is_schedule" to
                                            (submittedDefinition.obj("trigger").text("type") ==
                                                "clock"),
                                        "from_template" to false,
                                    ),
                                )
                            }
                    else
                        vm.api
                            .send<JsonObject>(
                                "PUT",
                                "/hook-rules/${segment(targetRuleId)}",
                                ruleObject(
                                    "ruleId" to JsonPrimitive(targetRuleId),
                                    "revision" to JsonPrimitive(revision),
                                    "definition" to submittedDefinition,
                                ),
                            )
                            .also {
                                Analytics.track(
                                    "rule_updated",
                                    mapOf(
                                        "is_schedule" to
                                            (submittedDefinition.obj("trigger").text("type") ==
                                                "clock")
                                    ),
                                )
                            }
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
                    draft != submittedDraft ||
                        !sameRuleDefinition(
                            result.obj("definition").orEmpty(),
                            submittedDefinition,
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
                recoveredRuleId = result.text("id")
                revision = result.text("revision")
                loadedVersion = result.text("version").toIntOrNull() ?: 0
                vm.notify(if (created) "Règle créée" else "Nouvelle version enregistrée")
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
    var reference by rememberSaveable { mutableStateOf(false) }
    var preview by rememberSaveable { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().testTag("rule-editor").imePadding()) {
        SignalPageHeader(
            if (targetRuleId.isBlank()) "Nouvelle règle" else "Code de la règle",
            if (loadedVersion > 0) "Version $loadedVersion" else "JavaScript",
            back = ::leave,
        ) {
            Button(
                onClick = ::save,
                enabled = ready && conflict == null,
                modifier = Modifier.testTag("rule-save"),
                contentPadding = PaddingValues(horizontal = 16.dp),
            ) {
                Text(if (targetRuleId.isBlank()) "Créer" else "Enregistrer")
            }
        }
        if (loading || saving) LinearProgressIndicator(Modifier.fillMaxWidth())
        Column(
            Modifier.weight(1f)
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (error.isNotBlank()) Text(error, color = MaterialTheme.colorScheme.error)
            if (loadFailed) {
                TextButton(onClick = { loadAttempt++ }) { Text("Réessayer le chargement") }
            }
            if (catalog != null && !canEdit) Text("Seul le créateur peut modifier cette règle.")
            if (retained.problem.value.isNotBlank()) {
                Text(retained.problem.value, color = MaterialTheme.colorScheme.error)
            }
            if ((loadFailed || retained.problem.value.isNotBlank()) && draft.isNotEmpty()) {
                if (draft.length <= maxCopyCharacters)
                    CopyButton("Copier le brouillon", draft, sensitive = true)
                else RuleSourceView(draft)
            }
            conflict?.let { latest ->
                Text(
                    "La version ${latest.text("version")} a été enregistrée pendant votre modification. Votre brouillon est conservé."
                )
                TextButton(onClick = { comparingConflict = !comparingConflict }) {
                    Text("Voir la version enregistrée")
                }
                if (comparingConflict) latest.obj("definition")?.let { SavedRuleSource(it) }
                TextButton(
                    onClick = {
                        val source = editorSource(latest.obj("definition")!!)
                        if (source.problem != null) {
                            error = source.problem
                            return@TextButton
                        }
                        draft = source.text
                        original = draft
                        revision = latest.text("revision")
                        loadedVersion = latest.text("version").toIntOrNull() ?: 0
                        conflict = null
                    }
                ) {
                    Text("Utiliser la version enregistrée")
                }
                Button(
                    enabled = ready,
                    onClick = {
                        revision = latest.text("revision")
                        loadedVersion = latest.text("version").toIntOrNull() ?: 0
                        conflict = null
                        save()
                    },
                ) {
                    Text("Enregistrer mon brouillon à la suite")
                }
            }
            if (original.isNotBlank() || draft.isNotEmpty()) {
                if (handler != null) {
                    fun update(next: RuleHandlerDraft) {
                        draft = next.encode()
                        checked = false
                    }
                    OutlinedTextField(
                        handler.name,
                        { update(handler.copy(name = it)) },
                        Modifier.fillMaxWidth(),
                        label = { Text("Nom") },
                        readOnly = !canEdit,
                        singleLine = true,
                    )
                    val settings = catalog.takeIf { canEdit }
                    if (settings != null) RuleSettings(handler, settings, ::update)
                    var advanced by rememberSaveable { mutableStateOf(false) }
                    TextButton(onClick = { advanced = !advanced }) {
                        Text(if (advanced) "Masquer les réglages avancés" else "Réglages avancés")
                    }
                    if (advanced) {
                        OutlinedTextField(
                            handler.trigger,
                            { update(handler.copy(trigger = it)) },
                            Modifier.fillMaxWidth(),
                            label = { Text("Déclencheur (JSON)") },
                            readOnly = !canEdit,
                            keyboardOptions = InputKeyboards.Literal,
                            maxLines = 4,
                        )
                        OutlinedTextField(
                            handler.options,
                            { update(handler.copy(options = it)) },
                            Modifier.fillMaxWidth(),
                            label = { Text("Paramètres (JSON)") },
                            readOnly = !canEdit,
                            keyboardOptions = InputKeyboards.Literal,
                            maxLines = 10,
                        )
                    }
                    if (targetRuleId.isBlank() && original == draft && catalog != null && canEdit) {
                        TextButton(
                            onClick = {
                                draft = starterCode(catalog!!, agentFilter, instanceFilter)
                                original = draft
                                checked = false
                            }
                        ) {
                            Text("Utiliser l’ancien format")
                        }
                    }
                }
                val body = handler?.body ?: draft
                var field by remember { mutableStateOf(TextFieldValue(body)) }
                val current = if (field.text == body) field else TextFieldValue(body)

                fun edit(next: TextFieldValue) {
                    field = next
                    if (next.text == body) return
                    draft = handler?.copy(body = next.text)?.encode() ?: next.text
                    checked = false
                }
                if (handler != null && canEdit && current.selection.collapsed) {
                    val cursor = current.selection.start
                    val prefix = completionPrefix(body, cursor)
                    if (prefix != null) {
                        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState())) {
                            for (name in handlerMethods) {
                                if (name == prefix || !name.startsWith(prefix)) continue
                                TextButton(
                                    onClick = {
                                        val start = cursor - prefix.length
                                        val insertion =
                                            if (body.getOrNull(cursor) == '(') name else "$name()"
                                        val text = body.replaceRange(start, cursor, insertion)
                                        edit(
                                            TextFieldValue(text, TextRange(start + name.length + 1))
                                        )
                                    }
                                ) {
                                    Text("$name()")
                                }
                            }
                        }
                    }
                }
                OutlinedTextField(
                    value = current,
                    onValueChange = ::edit,
                    modifier = Modifier.fillMaxWidth().testTag("rule-code"),
                    label = { Text("Code JavaScript") },
                    visualTransformation = rememberRuleSyntax(),
                    readOnly = !canEdit,
                    minLines = 12,
                    maxLines = 24,
                    textStyle =
                        MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                    // Some keyboards still rewrite camelCase as words in prose fields.
                    keyboardOptions = InputKeyboards.Uri,
                )
                if (ask != null && canEdit) {
                    val name = handler?.name ?: definition.text("name")
                    RuleAskField(
                        if (targetRuleId.isBlank()) "Ou décrivez la règle à l’agent principal"
                        else "Demander un changement à l’agent principal"
                    ) {
                        ask(
                            if (targetRuleId.isBlank()) "Crée une règle : $it"
                            else "Modifie la règle « $name » : $it"
                        )
                    }
                }
                SignalRow(
                    "Aide",
                    "Les fonctions, agents et outils disponibles",
                    leading = { RowMark(CairnIcons.Code) },
                ) {
                    reference = true
                }
                Text(
                    when {
                        checking -> "Vérification…"
                        ready -> "Règle valide · " + definition.text("name")
                        draft.isBlank() -> "Saisissez le code de la règle."
                        else -> validationError
                    },
                    color =
                        if (validationError.isEmpty()) MaterialTheme.colorScheme.onSurfaceVariant
                        else MaterialTheme.colorScheme.error,
                )
                for (problem in problems) Text(
                    "${problem.path} ${problem.message}",
                    color = MaterialTheme.colorScheme.error,
                )
                for (warning in warnings) Text(warning)
                if (validationError.isNotEmpty())
                    TextButton(onClick = { validationAttempt++ }) { Text("Réessayer") }
                if (canEdit)
                    RuleTrial(
                        vm.api,
                        targetRuleId,
                        definition?.takeIf { valid },
                        catalog,
                    ) { id ->
                        catalog?.agents?.find { it.agentId == id }?.name ?: "un agent"
                    }
                definition?.let { compiled ->
                    val trigger = compiled.obj("trigger")
                    if (trigger.text("type") == "clock" && trigger.text("cron").isNotBlank()) {
                        ClockPreview(trigger.text("cron"), trigger.text("timezone"), vm.api)
                    }
                    TextButton(onClick = { preview = !preview }) {
                        Text(if (handler == null) "Règle compilée" else "Paramètres vérifiés")
                    }
                    if (preview) RuleSourceView(remember(compiled) { compiledSource(compiled) })
                }
            }
        }
    }

    if (reference)
        ModalBottomSheet(onDismissRequest = { reference = false }) {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text("JavaScript", style = MaterialTheme.typography.titleLarge)
                if (handler != null) {
                    Text(
                        "Le code s’exécute pour chaque événement avec payload, event, values et now (millisecondes Unix). La vérification ne lance aucune action. Déclarez chaque outil avec instanceId et tool dans handler.tools. Utilisez handler.startAgentId et handler.projectId pour choisir la cible."
                    )
                    RuleSourceView(
                        """
                        await cairn.startAgent({ prompt, key?, author?, ifBound?, deduplicationKey?, unlessRuleWorking? })
                        await cairn.callTool(instanceId, tool, input)
                        await cairn.storeValue(name, value, key?)
                        await cairn.ruleConversationWorking()
                        await cairn.valueEquals(name, expected)
                        await cairn.wait(seconds)
                        await cairn.steerConversation(key, message)
                        await cairn.cancelConversation(key)
                        await cairn.answerQuestion(key, answer)
                        """
                            .trimIndent()
                    )
                } else {
                    Text(
                        "Le code construit la règle à la vérification et à l’enregistrement. La vérification ne lance aucune action. Utilisez cel('payload.champ') ou template() pour les données de l’événement."
                    )
                    RuleSourceView(
                        """
                        rule({ name, executionAgentId, trigger, steps, limits?, description? })
                        action(id, actionObject, label)
                        clock(cron, timezone)
                        once(epochMs, timezone)
                        plugin(instanceId, hook)
                        conversation(hook)
                        when(id, condition, thenSteps, elseSteps)
                        all(...conditions)
                        any(...conditions)
                        not(condition)
                        compare(left, operator, right?)
                        authorIn(author, people)
                        authorStartedConversation(author, key)
                        conversationExists(key)
                        authorQuota(author, limit, windowMinutes)
                        ruleConversationWorking()
                        forEach(id, items, itemName, steps)
                        startAgent(id, agentId, prompt, options)
                        callTool(id, instanceId, tool, input)
                        steerConversation(id, key, message)
                        cancelConversation(id, key)
                        answerQuestion(id, key, answer)
                        storeValue(id, name, value, key?)
                        wait(id, seconds)
                        cel(expression)
                        template(text)
                        literal(value)
                        """
                            .trimIndent()
                    )
                }
                catalog?.let { loaded ->
                    Text("Agents", style = MaterialTheme.typography.titleMedium)
                    for (agent in loaded.agents) {
                        Text(agent.name)
                        RuleSourceView(agent.agentId, syntax = null)
                    }
                    Text("Catalogue", style = MaterialTheme.typography.titleMedium)
                    RuleSourceView(formatted.encodeToString(HookRuleCatalog.serializer(), loaded))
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
}
