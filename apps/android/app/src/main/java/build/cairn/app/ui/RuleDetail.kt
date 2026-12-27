package build.cairn.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleInput
import build.cairn.contracts.runHookRule
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

private enum class RulePage {
    Overview,
    Code,
    Versions,
}

/** One rule: when it runs, what it did, and its code. */
@Composable
internal fun RuleDetailPanel(
    vm: CairnViewModel,
    state: Workspace,
    rule: JsonObject,
    catalog: HookRuleCatalog?,
    changed: (JsonObject?) -> Unit,
    edit: (String) -> Unit,
    openConversation: (String) -> Unit,
    creator: String,
    refreshError: String,
    /** Absent where the rule sits beside the list. */
    back: (() -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    var page by rememberSaveable(rule.text("id")) { mutableStateOf(RulePage.Overview) }
    var latestTriggering by rememberSaveable(rule.text("id")) { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf(false) }
    var duplicateId by
        rememberSaveable(rule.text("id")) { mutableStateOf(java.util.UUID.randomUUID().toString()) }
    val definition = rule.obj("definition").orEmpty()
    val id = rule.text("id")
    val blocks = rule.list("blocks")
    fun run(work: suspend () -> Unit) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                work()
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // The page may be scrolled far from its top.
                vm.notify(e.message.orEmpty().ifBlank { "Impossible de modifier la règle." })
            } finally {
                busy = false
            }
        }
    }
    fun action(path: String, body: JsonObject = JsonObject(emptyMap())) = run {
        val saved: JsonObject =
            vm.api.send(
                "POST",
                "/hook-rules/${segment(id)}/$path",
                body.patch("ruleId" to JsonPrimitive(id)),
            )
        if (path == "enabled")
            Analytics.track(
                "rule_toggled",
                mapOf("enabled" to (body["enabled"]?.jsonPrimitive?.booleanOrNull ?: false)),
            )
        if (path == "duplicate") duplicateId = java.util.UUID.randomUUID().toString()
        changed(saved)
    }
    if (deleting)
        DeleteRuleDialog({ deleting = false }) {
            deleting = false
            run {
                vm.api.request("DELETE", "/hook-rules/${segment(id)}")
                Analytics.track("rule_deleted")
                changed(null)
            }
        }

    val name = definition.text("name")
    val scroll = rememberScrollState()
    if (page != RulePage.Overview) {
        BackHandler { page = RulePage.Overview }
        Column(Modifier.fillMaxSize()) {
            SignalPageHeader(
                if (page == RulePage.Code) "Code" else "Versions",
                name,
                back = { page = RulePage.Overview },
            )
            RuleBody {
                if (page == RulePage.Code) SavedRuleSource(JsonObject(definition))
                else
                    RuleVersionsPanel(openConversation) { cursor ->
                        val query = cursor?.let { "?cursor=${segment(it)}" }.orEmpty()
                        vm.api.get<JsonObject>("/hook-rules/${segment(id)}/versions$query")
                    }
            }
        }
        return
    }
    Column(Modifier.fillMaxSize().testTag("rule-detail")) {
        SignalPageHeader(
            name,
            "Version ${rule.text("version")}",
            back = back,
        ) {
            val disabled = blocks.any { it.text("kind") == "disabled" }
            if (rule.allowed(if (disabled) "enable" else "disable"))
                Switch(
                    checked = !disabled,
                    onCheckedChange = {
                        action("enabled", ruleObject("enabled" to JsonPrimitive(it)))
                    },
                    enabled = !busy,
                    modifier = Modifier.semantics { contentDescription = "Activer $name" },
                )
            RuleMenu(
                rule,
                busy,
                duplicate = {
                    action("duplicate", ruleObject("creationId" to JsonPrimitive(duplicateId)))
                },
                pause = {
                    action("emergency-pause", ruleObject("paused" to JsonPrimitive(it)))
                },
                delete = { deleting = true },
            )
        }
        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        RuleBody(scroll) {
            if (refreshError.isNotEmpty())
                Text(refreshError, color = MaterialTheme.colorScheme.error)
            blocks.forEach { block ->
                RuleBlockNotice(block) {
                    if (block.text("kind") == "budgetExhausted" && rule.allowed("liftBudget"))
                        TextButton(onClick = { action("budget") }, enabled = !busy) {
                            Text("Relancer le budget")
                        }
                }
            }
            RuleCard(
                rule,
                ruleSentence(
                    definition,
                    catalog,
                    ruleAgentName(state, definition.text("executionAgentId")),
                ),
                busy,
                edit = { edit(id) },
                launch = {
                    run {
                        latestTriggering = vm.api.runHookRule(HookRuleInput(id)).id
                        vm.notify("Règle lancée")
                    }
                },
            )
            rule.obj("repeatedOverlap")?.let {
                RuleOverlapNotice(it, true, openConversation = openConversation)
            }
            rule.list("warnings").forEach { warning ->
                Surface(
                    shape = RoundedCornerShape(16.dp),
                    color = MaterialTheme.colorScheme.tertiaryContainer,
                ) {
                    Text(
                        warning.text("message"),
                        Modifier.fillMaxWidth().padding(14.dp),
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
            if (definition.text("description").isNotBlank()) {
                SignalSection("Description")
                Text(
                    definition.text("description"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            RuleFlow(JsonObject(definition), catalog) { ruleAgentName(state, it) }
            // Its history and remembered values are its creator's, whom the owner stands in for.
            if (rule.allowed("edit") || state.isOwner)
                RuleTrial(vm.api, id, JsonObject(definition), catalog) { ruleAgentName(state, it) }
            RuleLately(vm, id)
            SignalSection("Historique")
            key(latestTriggering) { RuleHistoryPanel(vm, id, openConversation) }
            SignalSection("Contenu")
            Note("Créée par $creator")
            Column {
                SignalRow(
                    "Voir le code",
                    "JavaScript · version ${rule.text("version")}",
                    leading = { RowMark(CairnIcons.Code) },
                ) {
                    page = RulePage.Code
                }
                RowDivider()
                SignalRow(
                    "Versions",
                    "Ce qui a changé, et depuis où",
                    leading = { RowMark(CairnIcons.History) },
                ) {
                    page = RulePage.Versions
                }
            }
        }
    }
}

@Composable
internal fun RuleBody(
    scroll: ScrollState = rememberScrollState(),
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(Modifier.fillMaxSize().verticalScroll(scroll)) {
        Column(
            Modifier.widthIn(max = 760.dp)
                .fillMaxWidth()
                .padding(horizontal = 20.dp)
                .padding(top = 8.dp, bottom = LocalChatBottomInset.current + 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            content = content,
        )
    }
}

/**
 * « À chaque événement … de …, la règle agit avec les droits de … », each part of it told apart.
 */
@Composable
private fun ruleSentence(
    definition: Map<String, JsonElement>,
    catalog: HookRuleCatalog?,
    agent: String,
): AnnotatedString {
    val trigger = JsonObject(definition).obj("trigger")
    val part =
        SpanStyle(
            color = MaterialTheme.colorScheme.onPrimaryContainer,
            background = MaterialTheme.colorScheme.primaryContainer,
            fontWeight = FontWeight.SemiBold,
        )
    return buildAnnotatedString {
        fun strong(text: String) = withStyle(part) { append("\u00A0$text\u00A0") }
        val cron = trigger.text("cron")
        when {
            trigger.text("type") == "clock" && cron.isNotBlank() -> {
                strong(describeCron(cron))
                val timezone = trigger.text("timezone")
                if (timezone.isNotBlank()) append(" ($timezone)")
            }
            trigger.text("type") == "clock" -> {
                append("Une seule fois, ")
                strong(describeTrigger(trigger, catalog).second.removePrefix("Programmation · "))
            }
            else -> {
                val (source, title) = describeTrigger(trigger, catalog)
                append("À chaque événement ")
                strong(title)
                append(" de ")
                strong(source)
            }
        }
        append(", la règle agit avec les droits de ")
        strong(agent)
        append(".")
    }
}

@Composable
private fun RuleCard(
    rule: JsonObject,
    sentence: AnnotatedString,
    busy: Boolean,
    edit: () -> Unit,
    launch: () -> Unit,
) {
    Surface(
        shape = RoundedCornerShape(24.dp),
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Column(
            Modifier.fillMaxWidth().padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                sentence,
                style =
                    MaterialTheme.typography.bodyLarge.let {
                        it.copy(lineHeight = it.fontSize * 1.75f)
                    },
            )
            rule["nextRun"]?.jsonPrimitive?.longOrNull?.let { next ->
                Note("Prochaine exécution ${upcomingStamp(next)}")
            }
            val editable = rule.allowed("edit")
            val runnable = rule.allowed("runNow")
            if (editable || runnable)
                FlowRow(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (editable)
                        FilledTonalButton(
                            onClick = edit,
                            Modifier.weight(1f),
                            enabled = !busy,
                            contentPadding = PaddingValues(horizontal = 12.dp),
                        ) {
                            Icon(CairnIcons.Pencil, null, Modifier.size(16.dp))
                            Text("Modifier", Modifier.padding(start = 6.dp))
                        }
                    if (runnable)
                        Button(
                            onClick = launch,
                            Modifier.weight(1.35f),
                            enabled = !busy,
                            contentPadding = PaddingValues(horizontal = 12.dp),
                        ) {
                            Icon(CairnIcons.Play, null, Modifier.size(16.dp))
                            Text("Lancer maintenant", Modifier.padding(start = 6.dp))
                        }
                }
        }
    }
}

/** What keeps the rule from running, and who can lift it. */
@Composable
private fun RuleBlockNotice(block: JsonElement, action: @Composable () -> Unit) {
    val chosen = !ruleNeedsCare(ruleObject("blocks" to JsonArray(listOf(block))))
    Surface(
        shape = RoundedCornerShape(18.dp),
        color =
            if (chosen) MaterialTheme.colorScheme.surfaceContainerHigh
            else MaterialTheme.colorScheme.errorContainer,
    ) {
        Column(
            Modifier.fillMaxWidth().padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                ruleBlockTitles[block.text("kind")] ?: block.text("kind"),
                fontWeight = FontWeight.SemiBold,
            )
            if (block.text("reason").isNotBlank())
                Text(block.text("reason"), style = MaterialTheme.typography.bodySmall)
            Text(
                ruleBlockLifters[block.text("kind")].orEmpty(),
                style = MaterialTheme.typography.bodySmall,
            )
            action()
        }
    }
}

/** What the rule offers besides its switch; nothing when this account may do none of it. */
@Composable
private fun RuleMenu(
    rule: JsonObject,
    busy: Boolean,
    duplicate: () -> Unit,
    pause: (Boolean) -> Unit,
    delete: () -> Unit,
) {
    if (listOf("duplicate", "emergencyPause", "delete").none { rule.allowed(it) }) return
    var open by remember { mutableStateOf(false) }
    @Composable
    fun item(label: String, color: androidx.compose.ui.graphics.Color, action: () -> Unit) =
        DropdownMenuItem(
            text = { Text(label, color = color) },
            onClick = {
                open = false
                action()
            },
            enabled = !busy,
        )
    val ink = MaterialTheme.colorScheme.onSurface
    Box {
        RoundAction("Options de la règle", CairnIcons.More) { open = true }
        DropdownMenu(open, { open = false }) {
            if (rule.allowed("duplicate")) item("Dupliquer", ink, duplicate)
            if (rule.allowed("emergencyPause")) {
                val paused = rule.list("blocks").any { it.text("kind") == "emergencyPaused" }
                item(if (paused) "Lever la pause d’urgence" else "Pause d’urgence", ink) {
                    pause(!paused)
                }
            }
            if (rule.allowed("delete")) item("Supprimer", MaterialTheme.colorScheme.error, delete)
        }
    }
}

@Composable
private fun DeleteRuleDialog(close: () -> Unit, delete: () -> Unit) =
    AlertDialog(
        onDismissRequest = close,
        title = { Text("Supprimer cette règle ?") },
        text = {
            Text("Ses versions, ses valeurs mémorisées et son historique seront supprimés.")
        },
        confirmButton = { TextButton(onClick = delete) { Text("Supprimer") } },
        dismissButton = { TextButton(onClick = close) { Text("Annuler") } },
    )

@Composable
internal fun RuleVersionsPanel(
    openConversation: (String) -> Unit,
    fetch: suspend (String?) -> JsonObject,
) {
    var versions by remember { mutableStateOf<List<JsonElement>>(emptyList()) }
    var cursor by remember { mutableStateOf<String?>(null) }
    var loading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    suspend fun loadPage() {
        if (loading) return
        loading = true
        error = ""
        try {
            val page = fetch(cursor)
            versions = versions + page.list("versions")
            cursor = page["nextCursor"]?.jsonPrimitive?.contentOrNull
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = e.message.orEmpty()
        } finally {
            loading = false
        }
    }

    LaunchedEffect(Unit) { loadPage() }
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        if (error.isNotEmpty()) Text(error, color = MaterialTheme.colorScheme.error)
        versions.forEach { version ->
            Surface(
                shape = RoundedCornerShape(16.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow,
            ) {
                Column(Modifier.fillMaxWidth().padding(14.dp)) {
                    Text("Version ${version.text("version")}", fontWeight = FontWeight.SemiBold)
                    Text(
                        relativeStamp(
                            version.jsonObject["savedAt"]?.jsonPrimitive?.longOrNull ?: 0
                        ),
                        style = MaterialTheme.typography.bodySmall,
                    )
                    val source =
                        when (version.text("source")) {
                            "installationAgent" -> "par un agent"
                            "publicMcp" -> "depuis le MCP public"
                            "duplicate" -> "par duplication"
                            "template" -> "depuis un modèle"
                            else -> "depuis les applications"
                        }
                    Text("Enregistrée $source", style = MaterialTheme.typography.bodySmall)
                    if (version.text("conversationId").isNotBlank())
                        TextButton(onClick = { openConversation(version.text("conversationId")) }) {
                            Text("Ouvrir la conversation d’origine")
                        }
                    version.obj("definition")?.let { definition ->
                        Text(definition.text("name"))
                        var expanded by remember { mutableStateOf(false) }
                        TextButton(onClick = { expanded = !expanded }) {
                            Text(if (expanded) "Masquer le code" else "Voir le code")
                        }
                        if (expanded) SavedRuleSource(definition)
                    }
                }
            }
        }
        if (cursor != null || error.isNotEmpty())
            TextButton(onClick = { scope.launch { loadPage() } }, enabled = !loading) {
                Text(if (error.isEmpty()) "Charger les versions précédentes" else "Réessayer")
            }
    }
}

@Composable
internal fun RuleOverlapNotice(
    overlap: JsonObject,
    repeated: Boolean,
    checkOnly: Boolean = false,
    openConversation: (String) -> Unit,
) {
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = MaterialTheme.colorScheme.tertiaryContainer,
    ) {
        Column(Modifier.fillMaxWidth().padding(12.dp)) {
            Text(
                if (repeated)
                    "La même conversation travaille encore après trois chevauchements de suite."
                else if (checkOnly)
                    "Aucun lancement. Une conversation de la règle travaillait encore."
                else "Lancement ignoré car une conversation de la règle travaillait encore.",
                style = MaterialTheme.typography.bodySmall,
            )
            val chat = overlap.text("conversationId")
            if (chat.isNotBlank()) {
                TextButton(
                    onClick = {
                        Analytics.track("rule_overlap_opened", mapOf("repeated" to repeated))
                        openConversation(chat)
                    }
                ) {
                    Text("Voir la conversation en cause")
                }
            }
        }
    }
}

@Composable
internal fun RuleHistoryPanel(
    vm: CairnViewModel,
    ruleId: String,
    openConversation: (String) -> Unit,
) {
    var entries by remember(ruleId) { mutableStateOf<List<JsonElement>>(emptyList()) }
    var quiet by remember(ruleId) { mutableLongStateOf(0) }
    var refused by remember(ruleId) { mutableLongStateOf(0) }
    var cursor by remember(ruleId) { mutableStateOf<String?>(null) }
    var paged by remember(ruleId) { mutableStateOf(false) }
    var loading by remember(ruleId) { mutableStateOf(false) }
    // Only keep the expansion while the page containing its row is in memory.
    var expanded by remember(ruleId) { mutableStateOf("") }
    var detail by remember(ruleId) { mutableStateOf<JsonObject?>(null) }
    var error by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    suspend fun load(more: Boolean = false) {
        if (loading) return
        loading = true
        try {
            val output: JsonObject =
                vm.api.get(
                    "/hook-rules/${segment(ruleId)}/triggerings" +
                        if (more && cursor != null) "?cursor=${segment(cursor!!)}" else ""
                )
            if (more) paged = true
            entries =
                (if (more) entries + output.list("triggerings") else output.list("triggerings"))
                    .distinctBy { it.text("id") }
            quiet = output["withoutEffect"]?.jsonPrimitive?.longOrNull ?: 0
            refused = output["notAdmitted"]?.jsonPrimitive?.longOrNull ?: 0
            cursor = output["nextCursor"]?.jsonPrimitive?.contentOrNull
            error = ""
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = e.message.orEmpty()
        } finally {
            loading = false
        }
    }
    suspend fun loadDetail(id: String) {
        try {
            val loaded: JsonObject = vm.api.get("/hook-rule-triggerings/${segment(id)}")
            if (expanded == id) {
                detail = loaded
                entries = entries.map { if (it.text("id") == id) loaded else it }
                error = ""
            }
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            if (expanded == id) error = e.message.orEmpty()
        }
    }
    Poll("rule-history:${vm.api.cacheScope}:$ruleId", 5000) {
        if (expanded.isEmpty() && !paged) load()
        else if (detail.text("status") in setOf("running", "waiting", "retrying"))
            loadDetail(expanded)
    }
    LaunchedEffect(expanded) {
        detail = null
        if (expanded.isNotBlank()) loadDetail(expanded)
    }
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        if (quiet > 0)
            Note(
                "$quiet événements sans action (24 h)",
                about = "Événements sans action",
                help =
                    "$quiet événements sans action ni chevauchement enregistré ces dernières 24 h. Ils ne consomment pas le budget.",
            )
        if (refused > 0)
            Text(
                "$refused événements non admis : capacité ou délai d’admission dépassé.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
        if (error.isNotBlank()) Text(error, color = MaterialTheme.colorScheme.error)
        if (entries.isEmpty())
            Text(
                "Les déclenchements apparaîtront ici lorsqu’un événement fera agir la règle.",
                style = MaterialTheme.typography.bodyMedium,
            )
        entries.forEachIndexed { index, entry ->
            val id = entry.text("id")
            val open = expanded == id
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (index > 0) RowDivider(52.dp)
                SignalRow(
                    triggeringTitle(entry),
                    listOf(triggeringActions(entry), "v${entry.text("version")}")
                        .joinToString(" · "),
                    Modifier.semantics {
                        if (open)
                            collapse {
                                expanded = ""
                                true
                            }
                        else
                            expand {
                                expanded = id
                                true
                            }
                    },
                    leading = { TriggeringMark(entry.text("status")) },
                    trailing = {
                        Text(
                            relativeStamp(entry.time("createdAt") ?: 0),
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Icon(
                            if (open) CairnIcons.Up else CairnIcons.Down,
                            null,
                            Modifier.size(18.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    },
                ) {
                    expanded = if (open) "" else id
                }
                Column(
                    Modifier.fillMaxWidth().padding(start = 52.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    entry.obj("overlap")?.let {
                        RuleOverlapNotice(it, false, entry.text("actions") == "0", openConversation)
                    }
                    (entry.jsonObject["resumesAt"] as? JsonPrimitive)
                        ?.longOrNull
                        ?.takeIf { entry.text("status") != "completed" }
                        ?.let { at ->
                            Text(
                                "Reprise : ${upcomingStamp(at)}",
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    if (entry.text("error").isNotBlank())
                        Text(
                            entry.text("error"),
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    if (open) {
                        val loaded = detail
                        if (loaded == null) CircularProgressIndicator(Modifier.size(20.dp))
                        else if (loaded["detailsVisible"].flag() != true)
                            Text(
                                "Le détail est réservé au créateur, au propriétaire et aux personnes qui peuvent utiliser l’agent d’exécution.",
                                style = MaterialTheme.typography.bodySmall,
                            )
                        else {
                            loaded.list("steps").forEachIndexed { index, step ->
                                Text(
                                    "${index + 1}. ${step.text("label").ifBlank { step.text("nodeId") }} · ${triggeringStatusTitles[step.text("status")] ?: step.text("status")}",
                                    style = MaterialTheme.typography.labelLarge,
                                )
                                (step.jsonObject["attempts"] as? JsonPrimitive)
                                    ?.intOrNull
                                    ?.takeIf { it > 1 }
                                    ?.let { attempts ->
                                        Text(
                                            "$attempts tentatives",
                                            style = MaterialTheme.typography.bodySmall,
                                        )
                                    }
                                if (step.text("error").isNotEmpty())
                                    Text(
                                        step.text("error"),
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                val started = step.obj("result").text("conversationId")
                                if (
                                    step.text("kind") == "startAgent" &&
                                        step.text("status") == "completed" &&
                                        started.isNotBlank()
                                ) {
                                    TextButton(onClick = { openConversation(started) }) {
                                        Text("Ouvrir la conversation")
                                    }
                                }
                                RuleDataDisclosure("Entrée", step.jsonObject["input"])
                                RuleDataDisclosure("Résultat", step.jsonObject["result"])
                            }
                            RuleDataDisclosure(
                                "Événement reçu",
                                loaded["event"],
                            )
                        }
                    }
                }
            }
        }
        if (cursor != null)
            OutlinedButton(onClick = { scope.launch { load(true) } }, enabled = !loading) {
                Text("Voir les plus anciens")
            }
    }
}

private fun JsonElement?.time(key: String) =
    ((this as? JsonObject)?.get(key) as? JsonPrimitive)?.longOrNull

/** What became of a triggering, with how long it took once it ended. */
internal fun triggeringTitle(entry: JsonElement): String {
    val status = entry.text("status")
    val title = triggeringStatusTitles[status] ?: status
    val started = entry.time("createdAt")
    val finished = entry.time("finishedAt")
    if (status != "completed" || started == null || finished == null) return title
    return "$title en ${duration(finished - started)}"
}

private fun triggeringActions(entry: JsonElement): String =
    when (val count = entry.text("actions").toIntOrNull() ?: 0) {
        0 -> "Aucune action"
        1 -> "1 action"
        else -> "$count actions"
    }

@Composable
private fun TriggeringMark(status: String) {
    val colors = MaterialTheme.colorScheme
    when (status) {
        "completed" -> RowMark(CairnIcons.CircleCheck, signal.success)
        "failed" -> RowMark(CairnIcons.CircleX, colors.error)
        "stopped" -> RowMark(CairnIcons.CirclePause)
        "waiting" -> RowMark(CairnIcons.Hourglass)
        else -> RowMark(CairnIcons.CircleProgress, colors.primary)
    }
}

@Composable
internal fun RuleDataDisclosure(title: String, value: JsonElement?) {
    if (value == null || value is JsonNull) return
    var open by remember { mutableStateOf(false) }
    Column {
        TextButton(onClick = { open = !open }) { Text(if (open) "$title ⌃" else "$title ⌄") }
        if (open)
            SelectionContainer {
                Text(
                    wireJson.encodeToString(JsonElement.serializer(), value),
                    style = MaterialTheme.typography.bodySmall,
                )
            }
    }
}
