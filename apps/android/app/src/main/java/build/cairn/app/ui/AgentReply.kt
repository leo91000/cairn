package build.cairn.app.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.SharedPreferences
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import build.cairn.app.data.ReplyDrafts
import kotlinx.coroutines.flow.conflate
import kotlinx.serialization.json.*

internal val LocalReplyInteraction = compositionLocalOf<() -> Unit> { {} }

/** Only ordinary agent timeline messages pass through this renderer. */
@Composable
internal fun AgentReply(
    text: String,
    streaming: Boolean,
    identity: Pair<String, String>,
    drafts: ReplyDrafts,
    append: ((String) -> Unit)?,
) {
    val assets = LocalContext.current.assets
    val current by rememberUpdatedState(text)
    var resolved by remember(identity) { mutableStateOf<Pair<String, List<JsonObject>>?>(null) }

    LaunchedEffect(identity) {
        snapshotFlow { current }
            .conflate()
            .collect { message ->
                val input = buildJsonObject { put("text", message) }
                val parts = ReplyRuntime.evaluate(assets, input)?.items("parts").orEmpty()
                resolved = message to parts
            }
    }

    val parsed = resolved
    if (parsed == null) {
        val before = text.substringBefore("```cairn-ui")
        if (before.isNotBlank()) Markdown(before, reply = true)
        ReplyLoading()
        return
    }
    if (parsed.second.isEmpty()) {
        Markdown(parsed.first, streaming, reply = true)
        return
    }

    // Only the tail of the reply is still streaming.
    parsed.second.forEachIndexed { index, part ->
        if ("text" in part)
            Markdown(
                part.string("text"),
                streaming && index == parsed.second.lastIndex,
                reply = true,
            )
        else {
            val position = ReplyDrafts.Key(identity.first, identity.second, part.string("id"))
            key(position) {
                if (part.flag("pending") && streaming) ReplyLoading()
                else
                    ReplyBlock(
                        part,
                        drafts,
                        position,
                        append.takeIf { parsed.first == text },
                        streaming || parsed.first != text,
                    )
            }
        }
    }
}

@Composable
private fun ReplyLoading() {
    Column(Modifier.fillMaxWidth().heightIn(min = 88.dp).padding(12.dp)) {
        Text("Préparation de la réponse interactive…")
        LinearProgressIndicator(Modifier.fillMaxWidth())
    }
}

internal fun Context.copyReply(text: String) {
    getSystemService(ClipboardManager::class.java)
        ?.setPrimaryClip(ClipData.newPlainText("Cairn", text))
}

/** Local editor state belongs to a node, not to the window presenting it. */
internal class ReplyPane {
    val rows = androidx.compose.foundation.lazy.LazyListState()
    val files = androidx.compose.foundation.lazy.LazyListState()
    val horizontal = androidx.compose.foundation.ScrollState(0)
    val chartHorizontal = androidx.compose.foundation.ScrollState(0)
    val chartVertical = androidx.compose.foundation.ScrollState(0)
    val analysisHorizontal = androidx.compose.foundation.ScrollState(0)
    val analysisVertical = androidx.compose.foundation.ScrollState(0)
    val changesScroll = androidx.compose.foundation.ScrollState(0)
    val inspecting = mutableStateOf("")
    val bulkOpen = mutableStateOf(false)
    val bulkText = mutableStateOf("")
    val analysisOpen = mutableStateOf(false)
    val analysisFields = mutableMapOf<String, MutableState<String>>()

    fun field(key: String, initial: String) =
        analysisFields.getOrPut(key) { mutableStateOf(initial) }
}

internal class ReplyState(
    val ask: (String) -> Unit,
    val summary: () -> String,
    val section: () -> Map<String, String>,
    val edits: () -> JsonObject,
    val errors: () -> JsonObject,
    val edit: (String, JsonElement) -> Unit,
    val open: (String, String) -> Unit,
) {
    var target by mutableStateOf<String?>(null)
    private val panes = mutableMapOf<String, ReplyPane>()

    fun pane(id: String) = panes.getOrPut(id) { ReplyPane() }

    val galleries = mutableMapOf<String, ReplyGalleryState>()
    val uploads = mutableMapOf<String, ReplyUploadState>()

    fun release() {
        for (upload in uploads.values) upload.clear()
        uploads.clear()
        galleries.clear()
        panes.clear()
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ReplyBlock(
    part: JsonObject,
    drafts: ReplyDrafts,
    position: ReplyDrafts.Key,
    append: ((String) -> Unit)?,
    streaming: Boolean,
) {
    val context = LocalContext.current
    val interact by rememberUpdatedState(LocalReplyInteraction.current)
    val source = part.string("source")
    val pending = part.flag("pending")
    val history = remember(position, source) { ReplyHistory() }
    var wide by remember(position) { mutableStateOf(false) }
    val saved =
        remember(position) {
            drafts[position] ?: ReplyDrafts.Draft(source, JsonObject(emptyMap()), emptyMap())
        }
    // Edits can outlive the composition. Validate their old field definitions against
    // the incoming document before applying them to newly rendered controls.
    var editsSource by remember(saved) { mutableStateOf(saved.source) }
    var edits by remember(saved) { mutableStateOf(saved.edits) }
    var sections by remember(saved) { mutableStateOf(saved.sections) }
    var rendered by remember(saved) { mutableStateOf<ReplyPreview?>(null) }
    var notice by remember(saved) { mutableStateOf("") }
    val preferences =
        remember(context) {
            context.getSharedPreferences("interactive-replies", Context.MODE_PRIVATE)
        }
    var plain by remember(preferences) { mutableStateOf(preferences.getBoolean("textOnly", false)) }
    DisposableEffect(preferences) {
        val listener = SharedPreferences.OnSharedPreferenceChangeListener { prefs, key ->
            if (key == "textOnly") plain = prefs.getBoolean(key, false)
        }
        preferences.registerOnSharedPreferenceChangeListener(listener)
        onDispose { preferences.unregisterOnSharedPreferenceChangeListener(listener) }
    }
    var expanded by remember(position) { mutableStateOf(true) }
    var revision by remember(position) { mutableIntStateOf(0) }
    val rendering = LocalMarkdownRendering.current

    if (!pending && !plain) {
        LaunchedEffect(saved, source) {
            var memo = JsonObject(emptyMap())
            snapshotFlow { edits }
                .conflate()
                .collect { values ->
                    val request = buildJsonObject {
                        put("source", source)
                        put("values", values)
                        put("memo", memo)
                        put("reconcile", true)
                        if (values.isNotEmpty() && editsSource != source)
                            put("previous", editsSource)
                    }
                    val result = ReplyRuntime.evaluate(context.assets, request)
                    if (values != edits) return@collect
                    memo = result?.get("memo") as? JsonObject ?: JsonObject(emptyMap())
                    val discarded =
                        (result?.get("discarded") as? JsonArray)?.map { it.jsonPrimitive.content }
                    if (!discarded.isNullOrEmpty()) {
                        countReplyEvent("stale")
                        notice =
                            "La réponse a changé. Champs réinitialisés · " +
                                discarded.joinToString()
                        editsSource = source
                        edits = JsonObject(edits.filterKeys { it !in discarded })
                        sections = emptyMap()
                        revision++
                        drafts[position] = ReplyDrafts.Draft(source, edits, sections)
                        return@collect
                    }
                    val previous = rendered
                    if (result?.containsKey("error") == true)
                        countReplyEvent(
                            if (result.string("error").contains("unsupported")) "unsupported"
                            else "invalid"
                        )
                    else if (result != null && previous?.output?.containsKey("error") == true)
                        countReplyEvent("repaired")
                    if (result != null && "error" in result && values.isNotEmpty()) {
                        if (
                            previous?.source == source &&
                                previous.output?.containsKey("nodes") == true
                        ) {
                            notice = "Modification incompatible avec cet aperçu."
                            edits = previous.edits
                        } else {
                            notice =
                                "La réponse a changé. Les valeurs incompatibles ont été réinitialisées."
                            countReplyEvent("stale")
                            notice += " " + edits.keys.joinToString()
                            editsSource = source
                            edits = JsonObject(emptyMap())
                            sections = emptyMap()
                            revision++
                        }
                        drafts[position] = ReplyDrafts.Draft(editsSource, edits, sections)
                        return@collect
                    }
                    if (result?.containsKey("nodes") == true && source != editsSource) {
                        editsSource = source
                        if (values.isNotEmpty())
                            drafts[position] = ReplyDrafts.Draft(source, values, sections)
                    }
                    rendered = ReplyPreview(source, values, result)
                    rendering?.changed()
                }
        }
    }

    val result = rendered?.output
    val current = rendered?.edits == edits && rendered?.source == source
    val problem = result?.string("error").orEmpty()
    val summary = part.string("summary")
    val unavailable = result == null && rendered != null
    val valid = result?.flag("valid") == true && current && !pending
    val errors = result?.get("errors") as? JsonObject ?: JsonObject(emptyMap())
    fun restore(next: JsonObject) {
        interact()
        editsSource = source
        edits = next
        drafts[position] = ReplyDrafts.Draft(source, edits, sections)
        revision++
    }
    val handoff = append?.let { callback ->
        { text: String ->
            wide = false
            countReplyEvent("drafted")
            callback(text)
        }
    }
    val state =
        remember(saved, source) {
            ReplyState(
                ask = { selection ->
                    val report = rendered?.output
                    if (report != null)
                        history.selection =
                            "À propos de ${report.string("id")} · ${report.string("revision")}\n" +
                                selection.replyPrefix(4000)
                },
                summary = { rendered?.output?.string("draft").orEmpty() },
                section = { sections },
                edits = { edits },
                errors = {
                    rendered?.output?.get("errors") as? JsonObject ?: JsonObject(emptyMap())
                },
                edit = { id, value ->
                    interact()
                    notice = ""
                    history.push(edits)
                    edits = JsonObject(edits + (id to value))
                    drafts[position] = ReplyDrafts.Draft(editsSource, edits, sections)
                },
                open = { id, chosen ->
                    interact()
                    sections = sections + (id to chosen)
                    drafts[position] = ReplyDrafts.Draft(editsSource, edits, sections)
                },
            )
        }

    DisposableEffect(state, revision, plain) {
        onDispose { state.release() }
    }
    ReplyWorkspace(wide, { wide = false }) {
        OutlinedCard(
            Modifier.fillMaxWidth()
                .onPressDown(interact)
                .onFocusChanged { if (it.hasFocus) interact() }
                .focusGroup()
        ) {
            Column(
                Modifier.fillMaxWidth().padding(12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    "Réponse interactive · Aperçu local",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.primary,
                )
                if (summary.isNotBlank()) SelectionContainer { Text(summary) }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (!wide && !plain && !pending)
                        TextButton({
                            wide = true
                            expanded = true
                        }) {
                            Text("Agrandir")
                        }
                    TextButton({ expanded = !expanded }) {
                        Text(if (expanded) "Réduire" else "Développer")
                    }
                    if (!pending) {
                        TextButton({ preferences.edit().putBoolean("textOnly", !plain).apply() }) {
                            Text(if (plain) "Activer les réponses interactives" else "Texte seul")
                        }
                    }
                    if (summary.isNotEmpty())
                        TextButton({
                            context.copyReply(
                                if (valid && !plain) result.string("draft") else summary
                            )
                        }) {
                            Text("Copier le texte")
                        }
                }
                if (!expanded) return@Column

                if (notice.isNotBlank())
                    Text(notice, Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                when {
                    pending -> Text("Réponse interrompue. Demandez à l’agent de terminer ce bloc.")
                    plain -> Unit
                    unavailable -> Text("Aperçu indisponible. Le texte reste accessible.")
                    problem.isNotEmpty() ->
                        Text(
                            if (
                                problem.contains("unsupported version") ||
                                    problem.contains("component disabled")
                            )
                                "Ce format est indisponible. Utilisez le résumé."
                            else "Bloc invalide. Demandez à l’agent de le corriger."
                        )
                    result == null -> ReplyLoading()
                    else -> {
                        key(revision) { ReplyNodes(result.items("nodes"), state) }
                        if (errors.isNotEmpty()) {
                            Text(
                                "Corrigez ces valeurs pour préparer le brouillon",
                                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                            )
                            for ((id, message) in errors) {
                                TextButton({ state.target = id }) {
                                    Text(
                                        replyError(
                                            message.jsonPrimitive.content,
                                            JsonPrimitive(id) in result.elements("authoredErrors"),
                                        ),
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                }
                            }
                        }
                        ReplyWorkbench(
                            result,
                            valid,
                            source,
                            edits,
                            history,
                            ::restore,
                            handoff.takeIf { current },
                        )
                        ReplyDecision(
                            result,
                            if (valid && !streaming) result.string("review") else "",
                        )
                        if (handoff != null) {
                            Button(
                                {
                                    if (valid && rendered?.edits == edits)
                                        handoff(result.string("draft"))
                                },
                                enabled = valid,
                            ) {
                                Text("Ajouter au brouillon")
                            }
                        }
                    }
                }

                FlowRow {
                    if (!pending && !plain)
                        TextButton({
                            notice = ""
                            history.push(edits)
                            editsSource = source
                            edits = JsonObject(emptyMap())
                            sections = emptyMap()
                            drafts[position] = ReplyDrafts.Draft(editsSource, edits, sections)
                            revision++
                        }) {
                            Text("Réinitialiser")
                        }
                    var show by remember { mutableStateOf(false) }
                    TextButton({ show = !show }) {
                        Text(if (show) "Masquer la source" else "Voir la source")
                    }
                    if (show)
                        SelectionContainer {
                            Text(
                                source.replyPrefix(16384) +
                                    if (source.length > 16384) "\n… (extrait)" else "",
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                }
            }
        }
    }
}

private data class ReplyPreview(val source: String, val edits: JsonObject, val output: JsonObject?)

internal fun replyError(error: String, authored: Boolean = false): String =
    if (authored) error
    else
        when (error) {
            "Invalid date" -> "Date invalide"
            "Invalid time" -> "Heure invalide"
            "Invalid zone" -> "Fuseau invalide"
            "Invalid color" -> "Couleur invalide"
            "Use up to 20 unique tags" -> "Saisissez au plus 20 étiquettes distinctes"
            "Add more rows" -> "Ajoutez des lignes"
            "Check the range" -> "Vérifiez les bornes"
            "Commit or discard pending cells" -> "Validez ou annulez les modifications en attente"
            "Check the date, unit or range" -> "Vérifiez la date, l’unité ou les bornes"
            "Narrow the pivot to 400 cells" -> "Limitez le tableau croisé à 400 cellules"
            "Use valid timestamps in start–end order" ->
                "Vérifiez les dates et placez le début avant la fin"
            "Use positive sizes" -> "Utilisez des valeurs positives"
            "Include a non-zero size" -> "Utilisez au moins une valeur non nulle"
            "Use nonnegative sizes" -> "Utilisez des valeurs positives ou nulles"
            "Check lower, estimate and upper values" -> "Vérifiez les bornes et l’estimation"
            "Required" -> "Champ obligatoire"
            "Missing input" -> "Valeur manquante"
            "Division by zero" -> "Division par zéro"
            "Out of range" -> "Valeur hors limites"
            "Choose a number on the scale" -> "Respectez les limites et le pas indiqués"
            else ->
                if (error.startsWith("Check ")) "Vérifiez " + error.removePrefix("Check ")
                else if (error.startsWith("Choose ") && error.endsWith(" options"))
                    "Choisissez ${error.removePrefix("Choose ")}"
                else error
        }
