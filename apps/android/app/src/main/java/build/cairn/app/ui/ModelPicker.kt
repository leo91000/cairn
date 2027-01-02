@file:OptIn(
    androidx.compose.material3.ExperimentalMaterial3Api::class,
    androidx.compose.foundation.layout.ExperimentalLayoutApi::class,
)

package build.cairn.app.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

internal const val ACP_COMPATIBILITY =
    "Linux x86-64 en mode YOLO dans une VM Firecracker. Grok Build accepte aussi les machines natives. Chaque conversation garde son instance. Les messages attendent le tour suivant. Plan, pilotage en cours de tour, questions à côté, compaction et modèle de secours sont indisponibles."

internal fun effortLabel(value: String): String =
    when (value) {
        "none" -> "Aucun"
        "minimal" -> "Minimal"
        "low" -> "Faible"
        "medium" -> "Moyen"
        "high" -> "Élevé"
        "xhigh" -> "Très élevé"
        "max" -> "Maximal"
        "ultra" -> "Ultra"
        "persistent" -> "Persistant"
        "" -> "Par défaut"
        else -> value
    }

internal fun pickerAppliedReasoning(
    selectedModel: CodingAgentModel?,
    reasoning: String,
    inheritedReasoning: String,
): String = reasoning.ifBlank {
    inheritedReasoning.ifBlank { selectedModel?.defaultReasoningEffort.orEmpty() }
}

internal sealed interface ResumeReasoningIntent {
    data object Untouched : ResumeReasoningIntent

    data object ModelDefault : ResumeReasoningIntent

    data class Effort(val value: String) : ResumeReasoningIntent
}

internal fun resumeSelectionReasoning(
    intent: ResumeReasoningIntent,
    reasoning: String,
    savedReasoning: String,
    modelChanged: Boolean,
    modelDefault: String,
): String =
    when (intent) {
        is ResumeReasoningIntent.Effort -> intent.value
        ResumeReasoningIntent.ModelDefault -> modelDefault
        ResumeReasoningIntent.Untouched ->
            reasoning.ifBlank {
                if (modelChanged) modelDefault else savedReasoning
            }
    }

internal fun providerLabel(value: String) = codingAgent(value).label

private fun deProvider(value: String): String {
    val label = providerLabel(value)
    val first = label.firstOrNull()?.lowercaseChar()
    return if (first != null && first in "aeiouyàâéèêëîïôùûü") "d’$label" else "de $label"
}

private fun stripContextVariant(value: String): String {
    val lower = value.lowercase()
    if (lower.endsWith(']')) {
        val open = lower.lastIndexOf('[')
        if (open > 0 && open < lower.length - 2) return lower.substring(0, open)
    }
    return lower
}

private fun claudeModelFamily(model: String): String? {
    val base = stripContextVariant(model)
    if (!base.startsWith("claude-")) return null
    return base.removePrefix("claude-").split('-').firstOrNull { part ->
        part.isNotEmpty() && part.all { it in 'a'..'z' }
    }
}

/**
 * Whether [item] is Claude's direct concrete or family alias for [resolvedModel], excluding hybrid
 * mode aliases such as `opusplan` or `opusplan[1m]`.
 */
internal fun isClaudeDirectDefaultAlias(item: CodingAgentModel, resolvedModel: String): Boolean {
    if (resolvedModel.isBlank() || item.model == "default" || item.resolvedModel != resolvedModel)
        return false
    if (item.model.equals(resolvedModel, ignoreCase = true)) return true
    val family = claudeModelFamily(resolvedModel)
    return family != null && stripContextVariant(item.model) == family
}

internal fun findCatalogModel(
    models: List<CodingAgentModel>,
    provider: String,
    value: String,
): CodingAgentModel? {
    if (value.isBlank()) return null
    val exact = models.find { it.matches(value) }
    if (exact != null || provider != "claude") return exact
    val claudeDefault = models.find { it.model == "default" }
    if (claudeDefault == null || claudeDefault.resolvedModel != value) return null
    return models.find {
        it != claudeDefault && !it.hidden && isClaudeDirectDefaultAlias(it, value)
    } ?: claudeDefault
}

internal fun selectedModel(
    catalog: ModelCatalog,
    model: String,
    defaultModel: String,
    provider: String = "",
): CodingAgentModel? {
    val name = model.ifBlank { defaultModel }
    return if (name.isNotBlank()) findCatalogModel(catalog.models, provider, name)
    else catalog.models.find { it.isDefault }
}

internal fun resumeSelectionModelId(
    selectedModel: CodingAgentModel?,
    model: String,
    savedModel: String,
): String = model.ifBlank { savedModel.ifBlank { selectedModel?.model.orEmpty() } }

internal fun billingLabel(value: String) =
    when (value) {
        "subscription" -> "Inclus"
        "credits" -> "Crédits"
        else -> "Votre clé"
    }

internal val ClaudeTint = Color(0xFFD97757)
private val ModelCardShape = RoundedCornerShape(18.dp)

// Simple Icons (CC0) brand marks, matching the web app's provider icons.
internal fun brandMark(name: String, path: String) =
    ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
        .addPath(addPathNodes(path), fill = SolidColor(Color.Black))
        .build()

private val ClaudeMark by lazy {
    brandMark(
        "Claude",
        "m4.714 15.956l4.718-2.648l.079-.23l-.08-.128h-.23l-.79-.048l-2.695-.073l-2.337-.097l-2.265-.122l-.57-.121l-.535-.704l.055-.353l.48-.321l.685.06l1.518.104l2.277.157l1.651.098l2.447.255h.389l.054-.158l-.133-.097l-.103-.098l-2.356-1.596l-2.55-1.688l-1.336-.972l-.722-.491L2 6.223l-.158-1.008l.656-.722l.88.06l.224.061l.893.686l1.906 1.476l2.49 1.833l.364.304l.146-.104l.018-.072l-.164-.274l-1.354-2.446l-1.445-2.49l-.644-1.032l-.17-.619a3 3 0 0 1-.103-.729L6.287.133L6.7 0l.995.134l.42.364l.619 1.415L9.735 4.14l1.555 3.03l.455.898l.243.832l.09.255h.159V9.01l.127-1.706l.237-2.095l.23-2.695l.08-.76l.376-.91l.747-.492l.583.28l.48.685l-.067.444l-.286 1.851l-.558 2.903l-.365 1.942h.213l.243-.242l.983-1.306l1.652-2.064l.728-.82l.85-.904l.547-.431h1.032l.759 1.129l-.34 1.166l-1.063 1.347l-.88 1.142l-1.263 1.7l-.79 1.36l.074.11l.188-.02l2.853-.606l1.542-.28l1.84-.315l.832.388l.09.395l-.327.807l-1.967.486l-2.307.462l-3.436.813l-.043.03l.049.061l1.548.146l.662.036h1.62l3.018.225l.79.522l.473.638l-.08.485l-1.213.62l-1.64-.389l-3.825-.91l-1.31-.329h-.183v.11l1.093 1.068l2.003 1.81l2.508 2.33l.127.578l-.321.455l-.34-.049l-2.204-1.657l-.85-.747l-1.925-1.62h-.127v.17l.443.649l2.343 3.521l.122 1.08l-.17.353l-.607.213l-.668-.122l-1.372-1.924l-1.415-2.168l-1.141-1.943l-.14.08l-.674 7.254l-.316.37l-.728.28l-.607-.461l-.322-.747l.322-1.476l.388-1.924l.316-1.53l.285-1.9l.17-.632l-.012-.042l-.14.018l-1.432 1.967l-2.18 2.945l-1.724 1.845l-.413.164l-.716-.37l.066-.662l.401-.589l2.386-3.036l1.439-1.882l.929-1.086l-.006-.158h-.055L4.138 18.56l-1.13.146l-.485-.456l.06-.746l.231-.243l1.907-1.312Z",
    )
}
private val OpenAiMark by lazy {
    brandMark(
        "OpenAI",
        "M22.282 9.821a6 6 0 0 0-.516-4.91a6.05 6.05 0 0 0-6.51-2.9A6.065 6.065 0 0 0 4.981 4.18a6 6 0 0 0-3.998 2.9a6.05 6.05 0 0 0 .743 7.097a5.98 5.98 0 0 0 .51 4.911a6.05 6.05 0 0 0 6.515 2.9A6 6 0 0 0 13.26 24a6.06 6.06 0 0 0 5.772-4.206a6 6 0 0 0 3.997-2.9a6.06 6.06 0 0 0-.747-7.073M13.26 22.43a4.48 4.48 0 0 1-2.876-1.04l.141-.081l4.779-2.758a.8.8 0 0 0 .392-.681v-6.737l2.02 1.168a.07.07 0 0 1 .038.052v5.583a4.504 4.504 0 0 1-4.494 4.494M3.6 18.304a4.47 4.47 0 0 1-.535-3.014l.142.085l4.783 2.759a.77.77 0 0 0 .78 0l5.843-3.369v2.332a.08.08 0 0 1-.033.062L9.74 19.95a4.5 4.5 0 0 1-6.14-1.646M2.34 7.896a4.5 4.5 0 0 1 2.366-1.973V11.6a.77.77 0 0 0 .388.677l5.815 3.354l-2.02 1.168a.08.08 0 0 1-.071 0l-4.83-2.786A4.504 4.504 0 0 1 2.34 7.872zm16.597 3.855l-5.833-3.387L15.119 7.2a.08.08 0 0 1 .071 0l4.83 2.791a4.494 4.494 0 0 1-.676 8.105v-5.678a.79.79 0 0 0-.407-.667m2.01-3.023l-.141-.085l-4.774-2.782a.78.78 0 0 0-.785 0L9.409 9.23V6.897a.07.07 0 0 1 .028-.061l4.83-2.787a4.5 4.5 0 0 1 6.68 4.66zm-12.64 4.135l-2.02-1.164a.08.08 0 0 1-.038-.057V6.075a4.5 4.5 0 0 1 7.375-3.453l-.142.08L8.704 5.46a.8.8 0 0 0-.393.681zm1.097-2.365l2.602-1.5l2.607 1.5v2.999l-2.597 1.5l-2.607-1.5Z",
    )
}

@Composable
internal fun ProviderMark(
    provider: String,
    size: Dp = 20.dp,
    tint: Color? = null,
    engine: Engine? = null,
) {
    val claude = provider == "claude"
    Icon(
        when (provider) {
            "claude" -> ClaudeMark
            "opencode" -> OpenCodeMark
            "antigravity" -> GeminiMark
            ACP -> engine?.mark ?: CairnIcons.Hub
            else -> OpenAiMark
        },
        null,
        Modifier.size(size),
        tint = tint ?: if (claude) ClaudeTint else MaterialTheme.colorScheme.onSurface,
    )
}

private val OpenCodeMark by lazy {
    brandMark("OpenCode", "M22 24H2V0h20zM17 4.8H7v14.4h10z")
}

// Simple Icons has no Antigravity mark; Antigravity runs Google's Gemini models.
private val GeminiMark by lazy {
    brandMark(
        "Antigravity",
        "M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68q.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58a12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68q-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96q2.19.93 3.81 2.55t2.55 3.81",
    )
}

private data class ConnectionObservation(val request: Long, val connected: Boolean)

/**
 * One entry point for the coding agent, model, reasoning effort and Codex speed, shared by the
 * composer and agent settings. Empty values preserve server inheritance. When [changeProvider] is
 * set, the sheet also switches between Codex and Claude Code; the caller supplies that provider's
 * catalog. When [changeSpeed] is set, Codex models listing speeds offer them; the speed is kept
 * across model changes. With [catalogs], agents whose catalog says no account can run are not
 * offered, except the chosen one and [savedProvider], the conversation's or saved agent's: the
 * sheet names them and, with [openConnections], leads to Connections. Opening the sheet refreshes
 * every agent's availability with [refreshCatalog]. A new choice waits for that check.
 */
@Composable
internal fun ModelPicker(
    catalog: ModelCatalog,
    model: String,
    reasoning: String,
    defaultModel: String = "",
    defaultReasoning: String = "",
    inherit: Boolean = false,
    enabled: Boolean = true,
    refresh: (suspend () -> ModelCatalog?)? = null,
    modifier: Modifier = Modifier,
    provider: String = "codex",
    changeProvider: ((String) -> Unit)? = null,
    switching: Boolean = false,
    field: Boolean = false,
    /** The choice is an agent's second model. */
    fallback: Boolean = false,
    conversationDefault: Boolean = false,
    speed: String = "",
    defaultSpeed: String = "",
    changeSpeed: ((String) -> Unit)? = null,
    onReasoningIntent: (ResumeReasoningIntent) -> Unit = {},
    catalogs: Map<String, ModelCatalog>? = null,
    savedProvider: String? = null,
    requireConnection: Boolean = false,
    refreshCatalog: (suspend (String) -> ModelCatalog?)? = null,
    searchCatalog: (suspend (String) -> ModelCatalog?)? = null,
    openConnections: (() -> Unit)? = null,
    onOpen: () -> Unit = {},
    offeredAgents: List<CodingAgent> =
        when {
            field && !fallback -> codingAgents
            provider == ACP -> listOf(codingAgent(ACP))
            else -> codingAgents.filterNot { it.provider == ACP }
        },
    change: (String, String) -> Unit,
) {
    var open by rememberSaveable { mutableStateOf(false) }
    val acp = provider == ACP
    val lastConnection = remember { mutableStateMapOf<String, ConnectionObservation>() }
    val verified = remember(open) { mutableStateMapOf<String, Boolean>() }
    var nextConnectionRequest by remember { mutableLongStateOf(0L) }
    fun applyConnection(value: String, connected: Boolean, request: Long) {
        val previous = lastConnection[value]
        if (previous == null || request >= previous.request)
            lastConnection[value] = ConnectionObservation(request, connected)
    }
    fun connectionFor(value: String): Boolean? =
        when {
            value in lastConnection -> lastConnection[value]?.connected
            value == provider -> catalog.connected
            else -> catalogs?.get(value)?.connected
        }
    val inheritedModel =
        if (inherit) defaultModel else catalog.nativeDefaults?.model ?: defaultModel
    val inheritedReasoning =
        if (inherit) defaultReasoning else catalog.nativeDefaults?.reasoning ?: defaultReasoning
    val inheritedSpeedValue =
        if (inherit) defaultSpeed else catalog.nativeDefaults?.speed ?: defaultSpeed
    val inheriting = inherit || catalog.nativeDefaults != null
    val disconnected = connectionFor(provider) == false
    val refreshingProviders = remember { mutableStateMapOf<String, Unit>() }
    val refreshErrors = remember { mutableStateMapOf<String, String>() }
    val refreshing = provider in refreshingProviders
    val refreshError = refreshErrors[provider].orEmpty()
    val scope = rememberCoroutineScope()
    suspend fun reload(): ModelCatalog? {
        if (provider in refreshingProviders || refresh == null) return null
        refreshingProviders[provider] = Unit
        refreshErrors.remove(provider)
        return try {
            refresh()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            refreshErrors[provider] = "Catalogue temporairement indisponible. Réessayez."
            null
        } finally {
            refreshingProviders.remove(provider)
        }
    }
    val allowsDefaultModel =
        !codingAgent(provider).requiresModel || (inheriting && inheritedModel.isNotBlank())
    val defaultEntry =
        if (!allowsDefaultModel) null
        else if (inheritedModel.isNotBlank())
            findCatalogModel(catalog.models, provider, inheritedModel)
        else catalog.models.find { it.isDefault }
    // Claude lists both its "default" alias and the direct family alias (e.g. "opus") for the same
    // resolved model. Merge only the "default" alias with its direct family/concrete alias so
    // distinct hybrid aliases sharing a resolved model (such as opusplan) stay separate.
    val mergedDefaultAlias =
        if (provider == "claude" && !defaultEntry?.resolvedModel.isNullOrBlank()) {
            val resolved = defaultEntry!!.resolvedModel!!
            if (defaultEntry.model == "default")
                catalog.models.find { !it.hidden && isClaudeDirectDefaultAlias(it, resolved) }
            else
                catalog.models.find {
                    it.model == "default" &&
                        !it.hidden &&
                        !it.resolvedModel.isNullOrBlank() &&
                        isClaudeDirectDefaultAlias(defaultEntry, it.resolvedModel)
                }
        } else null
    val explicitMatch = findCatalogModel(catalog.models, provider, model)
    val chosen = selectedModel(catalog, model, inheritedModel, provider)
    // A pinned route offers its own reasoning levels; Auto offers those all routes share.
    val pinnedModel = model.ifBlank { inheritedModel }
    val route = chosen?.route(pinnedModel)
    val selected =
        route?.let { chosen.copy(supportedReasoningEfforts = it.supportedReasoningEfforts) }
            ?: chosen
    LaunchedEffect(provider, catalog.models, model, inheritedModel, inheriting, disconnected) {
        if (
            !acp &&
                !disconnected &&
                codingAgent(provider).requiresModel &&
                model.isBlank() &&
                !inheriting
        ) {
            onReasoningIntent(ResumeReasoningIntent.Untouched)
            val next =
                catalog.models.find { it.isDefault && !it.hidden }
                    ?: catalog.models.find { !it.hidden }
            if (next != null) change(next.model, "")
        }
    }
    val followsReasoningDefault =
        inheriting &&
            (model.isBlank() || (field && !conversationDefault && inheritedReasoning.isNotBlank()))
    val inheritedEffort =
        if (followsReasoningDefault)
            inheritedReasoning.ifBlank { selected?.defaultReasoningEffort.orEmpty() }
        else selected?.defaultReasoningEffort.orEmpty()
    val effectiveEffort = pickerAppliedReasoning(selected, reasoning, inheritedEffort)
    // Speeds Codex names in this catalog, to label a saved speed the selected model lacks.
    val knownTiers = catalog.models.flatMap { it.serviceTiers.orEmpty() }
    val inheritedSpeed = if (inheriting) inheritedSpeedValue else ""
    val speedShown =
        changeSpeed != null && showsSpeed(provider, selected, speed.ifBlank { inheritedSpeed })
    // A speed the model lacks runs at standard speed, so the trigger never claims it.
    val appliedSpeed =
        pickerAppliedSpeed(provider, selected, speed, inheritedSpeed, changeSpeed != null)
    // A speed not every account confirms, or a model whose speeds are unknown, is only requested.
    val speedUncertain = selected?.serviceTiers?.any { it.id == appliedSpeed && it.limited } ?: true
    val speedTag =
        appliedSpeed
            .takeIf { it != STANDARD_SPEED }
            ?.let { speedLabel(it, knownTiers) + if (speedUncertain) " demandée" else "" }
            .orEmpty()
    val selectedEngine = modelEngine(provider, selected?.description)
    val modelLabel =
        listOfNotNull(
                selected?.displayName?.ifBlank { selected.model }
                    ?: model
                        .ifBlank { inheritedModel }
                        .ifBlank { if (acp) "Choisir une instance" else "Modèle par défaut" },
                route?.providerName?.ifBlank { null },
            )
            .joinToString(" · ")
    val summary =
        listOfNotNull(
                if (changeProvider != null || field)
                    selectedEngine?.label ?: providerLabel(provider)
                else null,
                modelLabel,
                effectiveEffort
                    .takeIf { it.isNotBlank() }
                    ?.let { "effort ${effortLabel(it).lowercase()}" },
                speedTag.ifBlank { null }?.let { "vitesse $it" },
            )
            .joinToString(" · ")
    fun show() {
        Analytics.track(
            "model_picker_opened",
            mapOf("coding_agent" to provider, "surface" to if (field) "field" else "pill"),
        )
        onOpen()
        open = true
    }
    Box(modifier) {
        if (field)
            FieldTrigger(
                provider,
                selectedEngine,
                modelLabel,
                effectiveEffort,
                speedTag,
                enabled,
                summary,
                fallback,
                ::show,
            )
        else
            PillTrigger(
                provider,
                selectedEngine,
                modelLabel,
                effectiveEffort,
                speedTag,
                enabled,
                summary,
                ::show,
            )
    }
    if (open)
        ModalBottomSheet(
            onDismissRequest = { open = false },
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            containerColor = MaterialTheme.colorScheme.surface,
        ) {
            var discoveryAttempt by remember { mutableIntStateOf(0) }
            var inventoryCycle by remember { mutableIntStateOf(0) }
            val checkingConnections = refreshCatalog != null && verified.size < offeredAgents.size
            suspend fun refreshInventory() {
                val request = ++nextConnectionRequest
                val fresh = reload() ?: return
                if (refreshCatalog == null) return
                applyConnection(provider, fresh.connected, request)
                // A discarded inventory result can reflect a credential rejected by the CLI.
                if (fresh.connected != lastConnection[provider]?.connected) discoveryAttempt++
            }
            if (refreshCatalog != null) {
                Poll(discoveryAttempt, 300_000) {
                    // This includes lifecycle restarts and periodic checks, even when
                    // every availability call completes in the same frame.
                    inventoryCycle++
                    verified.clear()
                    coroutineScope {
                        offeredAgents.forEach { agent ->
                            launch {
                                val request = ++nextConnectionRequest
                                val fresh = refreshCatalog(agent.provider)
                                if (fresh != null)
                                    applyConnection(agent.provider, fresh.connected, request)
                                verified[agent.provider] = fresh != null
                            }
                        }
                    }
                }
            }
            if (refresh != null) Poll(provider, 300_000) { refreshInventory() }
            var query by rememberSaveable { mutableStateOf("") }
            var searching by rememberSaveable { mutableStateOf(false) }
            var pendingResult by remember { mutableStateOf<Pair<String, String>?>(null) }
            fun finishSearch() {
                searching = false
                query = ""
            }
            val connect = openConnections?.let {
                {
                    open = false
                    it()
                }
            }
            val redundantClaudeDefault =
                if (provider == "claude")
                    catalog.models
                        .find { it.model == "default" }
                        ?.takeIf { claudeDefault ->
                            claudeDefault != defaultEntry &&
                                !claudeDefault.resolvedModel.isNullOrBlank()
                        }
                        ?.let { claudeDefault ->
                            val alias =
                                catalog.models.find {
                                    !it.hidden &&
                                        isClaudeDirectDefaultAlias(
                                            it,
                                            claudeDefault.resolvedModel!!,
                                        )
                                }
                            alias?.let { claudeDefault to it }
                        }
                else null
            val defaultPinModel =
                when {
                    defaultEntry == null -> ""
                    defaultEntry.model != "default" ->
                        if (
                            inheritedModel.isNotBlank() &&
                                defaultEntry.route(inheritedModel) != null
                        )
                            inheritedModel
                        else defaultEntry.model
                    else -> mergedDefaultAlias?.model ?: defaultEntry.resolvedModel.orEmpty()
                }
            val visible = buildList {
                val filtered =
                    catalog.models.filter { item ->
                        if (acp && !field) {
                            val instance = acpInstance(inheritedModel) ?: return@filter false
                            if (acpInstance(item.model) != instance) return@filter false
                        }
                        if (item == mergedDefaultAlias) return@filter false
                        if (item == redundantClaudeDefault?.first && explicitMatch != item)
                            return@filter false
                        !item.hidden || item == explicitMatch || item == defaultEntry
                    }
                if (defaultEntry != null && defaultEntry in filtered) {
                    add(defaultEntry)
                    addAll(filtered.filter { it != defaultEntry })
                } else {
                    addAll(filtered)
                }
            }
            fun visibleRoutes(item: CodingAgentModel) =
                item.routes.filter { !it.hidden || it.model == pinnedModel }

            fun selectedRow(item: CodingAgentModel) =
                if (item == defaultEntry)
                    model.isBlank() ||
                        explicitMatch == item ||
                        (mergedDefaultAlias != null && explicitMatch == mergedDefaultAlias)
                else model.isNotBlank() && explicitMatch == item

            fun chooseRow(item: CodingAgentModel) {
                finishSearch()
                if (!selectedRow(item)) {
                    onReasoningIntent(ResumeReasoningIntent.Untouched)
                    change(if (item == defaultEntry) "" else item.model, "")
                }
            }

            // Resolve the result after the destination's saved selection and defaults are in scope.
            LaunchedEffect(provider, pendingResult) {
                val (target, id) = pendingResult ?: return@LaunchedEffect
                if (target == provider) {
                    pendingResult = null
                    visible
                        .find {
                            it.model == id ||
                                (it == defaultEntry && mergedDefaultAlias?.model == id) ||
                                (id == redundantClaudeDefault?.first?.model &&
                                    it == redundantClaudeDefault.second)
                        }
                        ?.let(::chooseRow)
                }
            }

            val words = query.trim().split(Regex("\\s+"))
            fun matches(
                value: String,
                item: CodingAgentModel,
                alias: CodingAgentModel? = null,
            ): Boolean {
                val text =
                    listOfNotNull(
                            providerLabel(value),
                            modelEngine(value, item.description)?.label,
                            item.displayName,
                            item.model,
                            item.resolvedModel,
                            alias?.model,
                            alias?.displayName,
                        )
                        .joinToString(" ")
                return words.all { text.contains(it, ignoreCase = true) }
            }
            val models =
                when {
                    disconnected -> emptyList()
                    query.isBlank() -> visible
                    else ->
                        visible.filter { item ->
                            val alias =
                                when (item) {
                                    defaultEntry -> mergedDefaultAlias
                                    redundantClaudeDefault?.second -> redundantClaudeDefault?.first
                                    else -> null
                                }
                            matches(provider, item, alias?.takeUnless { it.hidden })
                        }
                }
            val searchCandidates =
                if (changeProvider == null) emptyList()
                else
                    offeredAgents
                        .map { it.provider }
                        .filter {
                            it != provider &&
                                (query.isNotBlank() || (field && it == ACP && !fallback))
                        }
            val searchAgents = searchCandidates.filter {
                connectionFor(it) == true && (refreshCatalog == null || verified[it] == true)
            }
            // Visiting an agent refreshes its inventory. Recheck on the next search and
            // always read rows from the same catalog used to resolve the selection.
            val searched =
                remember(provider, inventoryCycle) { mutableStateMapOf<String, Boolean>() }
            LaunchedEffect(searchAgents, inventoryCycle) {
                if (searchCatalog != null) {
                    searchAgents
                        .filter { it !in searched }
                        .forEach { value ->
                            launch {
                                val request = ++nextConnectionRequest
                                val fresh = searchCatalog(value)
                                if (fresh != null) applyConnection(value, fresh.connected, request)
                                searched[value] =
                                    fresh != null && (!fresh.stale || fresh.models.isNotEmpty())
                            }
                        }
                }
            }
            val otherResults = searchAgents.flatMap { value ->
                // A cached catalog can have different defaults. Only offer refreshed results.
                val inventory = catalogs?.get(value)
                if (inventory == null || (searchCatalog != null && searched[value] != true))
                    return@flatMap emptyList()
                val rows = inventory.models
                rows
                    .filter { item ->
                        val resolved = item.resolvedModel
                        !item.hidden &&
                            (query.isNotBlank() || modelEngine(value, item.description) != null) &&
                            matches(value, item) &&
                            !(value == "claude" &&
                                item.model == "default" &&
                                !resolved.isNullOrBlank() &&
                                rows.any {
                                    !it.hidden &&
                                        isClaudeDirectDefaultAlias(it, resolved) &&
                                        matches(value, it)
                                })
                    }
                    .map { value to it }
            }
            val inheritedNote =
                if (field) "défaut installation"
                else if (conversationDefault) "défaut conversation" else "défaut agent"
            val inheritedBadge = inheritedNote.replaceFirstChar { it.uppercase() }
            val hasInheritedModelBadge =
                inheriting &&
                    if (field) inheritedModel.isNotBlank()
                    else conversationDefault || inheritedModel.isNotBlank()
            val followDefaultLabel =
                if (inheritedModel.isNotBlank()) "Suivre le défaut de l’installation"
                else "Suivre le défaut ${deProvider(provider)}"
            val reasoningDefaultNote =
                if (followsReasoningDefault && inheritedReasoning.isNotBlank()) inheritedNote
                else "défaut"
            val reasoningFor: @Composable () -> Unit = {
                ReasoningControl(
                    selected,
                    reasoning,
                    inheritedEffort,
                    enabled,
                    onReasoningIntent,
                    hasExplicitModelSelection = model.isNotBlank(),
                    defaultNote = reasoningDefaultNote,
                ) {
                    change(model, it)
                }
                if (changeSpeed != null) {
                    if (speedShown)
                        SpeedControl(
                            selected,
                            knownTiers,
                            speed,
                            inheritedSpeed,
                            if (inheritedSpeed.isNotBlank()) inheritedNote else "défaut",
                            enabled,
                            changeSpeed,
                        )
                    else if (provider != "codex")
                        Text(
                            "${providerLabel(provider)} ne propose pas de réglage de vitesse.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                }
            }
            Column(
                Modifier.fillMaxWidth()
                    .testTag("model-settings-sheet")
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp)
                    .padding(bottom = 20.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            if (changeProvider != null) "Assistant et modèle" else "Modèle",
                            style = MaterialTheme.typography.titleMedium,
                        )
                        if (fallback)
                            Text(
                                "Utilisés quand le premier modèle est indisponible.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        if (inheriting && !field)
                            Text(
                                "Ces réglages s’appliquent au prochain message.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                    }
                    if (disconnected || visible.size <= 6)
                        IconButton(
                            onClick = { if (searching) finishSearch() else searching = true }
                        ) {
                            Icon(Icons.Default.Search, "Rechercher un modèle")
                        }
                    if (refresh != null || refreshCatalog != null)
                        IconButton(
                            onClick = {
                                if (refreshCatalog != null) discoveryAttempt++
                                if (refresh != null) scope.launch { refreshInventory() }
                            },
                            enabled =
                                if (refreshCatalog != null) !checkingConnections else !refreshing,
                            modifier =
                                Modifier.testTag("refresh-models").semantics {
                                    contentDescription =
                                        if (refreshing || checkingConnections)
                                            "Actualisation des modèles…"
                                        else "Actualiser les modèles"
                                },
                        ) {
                            if (refreshing || checkingConnections)
                                CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                            else Icon(Icons.Default.Refresh, null, Modifier.size(20.dp))
                        }
                    FilledTonalButton(onClick = { open = false }) { Text("Terminé") }
                }
                if (changeProvider != null) {
                    // A chat can return to its saved agent even if its account went away.
                    fun retained(value: String) =
                        value == savedProvider || (!requireConnection && value == provider)
                    val (offered, unconnected) =
                        offeredAgents.partition {
                            retained(it.provider) || connectionFor(it.provider) != false
                        }
                    Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
                        offered.forEach { agent ->
                            val value = agent.provider
                            val active = provider == value
                            Column(
                                Modifier.weight(1f).fillMaxHeight().selectable(
                                    selected = active,
                                    enabled =
                                        enabled &&
                                            (retained(value) ||
                                                refreshCatalog == null ||
                                                verified[value] == true),
                                    role = Role.Tab,
                                ) {
                                    if (!active) {
                                        finishSearch()
                                        changeProvider(value)
                                    }
                                },
                                horizontalAlignment = Alignment.CenterHorizontally,
                            ) {
                                ProviderMark(value, 20.dp)
                                Text(
                                    agent.label,
                                    style = MaterialTheme.typography.labelSmall,
                                    fontWeight = if (active) FontWeight.Bold else FontWeight.Normal,
                                    textAlign = TextAlign.Center,
                                )
                                if (connectionFor(value) == false)
                                    Text(
                                        "Connexion requise",
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                Spacer(Modifier.weight(1f))
                                HorizontalDivider(
                                    Modifier.padding(top = 6.dp),
                                    thickness = 2.dp,
                                    color =
                                        if (active) MaterialTheme.colorScheme.primary
                                        else MaterialTheme.colorScheme.outlineVariant,
                                )
                            }
                        }
                    }
                    if (query.isBlank() && otherResults.isNotEmpty()) {
                        Column(
                            Modifier.fillMaxWidth()
                                .heightIn(max = 144.dp)
                                .verticalScroll(rememberScrollState())
                        ) {
                            otherResults.forEach { (value, item) ->
                                val engine = modelEngine(value, item.description) ?: return@forEach
                                OutlinedButton(
                                    onClick = {
                                        pendingResult = value to item.model
                                        finishSearch()
                                        changeProvider(value)
                                    },
                                    enabled = enabled,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    ProviderMark(value, 18.dp, engine = engine)
                                    Spacer(Modifier.width(8.dp))
                                    Text(engine.label)
                                    Spacer(Modifier.width(8.dp))
                                    Text(
                                        item.displayName.substringBeforeLast(" · "),
                                        Modifier.weight(1f),
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                        }
                    }
                    if (unconnected.isNotEmpty())
                        UnconnectedAgents(unconnected.map { it.provider }, connect)
                    val alternateAgents = offeredAgents.filterNot { retained(it.provider) }
                    if (checkingConnections && alternateAgents.any { it.provider !in verified })
                        Text(
                            "Vérification des connexions…",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    else if (alternateAgents.any { verified[it.provider] == false })
                        Text(
                            "Certaines connexions n’ont pas pu être vérifiées.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    AnimatedVisibility(switching && !disconnected) {
                        Row(
                            Modifier.fillMaxWidth()
                                .background(
                                    MaterialTheme.colorScheme.primaryContainer,
                                    RoundedCornerShape(14.dp),
                                )
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Icon(
                                Icons.Default.Info,
                                null,
                                Modifier.size(18.dp),
                                tint = MaterialTheme.colorScheme.primary,
                            )
                            Text(
                                "Au prochain message, ${providerLabel(provider)} reprend le contexte et les fichiers.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurface,
                            )
                        }
                    }
                }
                if (searching || (!disconnected && visible.size > 6) || query.isNotBlank())
                    SearchField("Rechercher un modèle", query) { query = it }
                if (disconnected) {
                    Surface(
                        shape = RoundedCornerShape(12.dp),
                        color = MaterialTheme.colorScheme.surfaceContainerLow,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(
                            Modifier.padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Text(
                                "${providerLabel(provider)} a besoin d’une connexion",
                                style = MaterialTheme.typography.labelLarge,
                                color = MaterialTheme.colorScheme.error,
                            )
                            Text(
                                when {
                                    requireConnection ->
                                        "Connectez cet assistant ou choisissez-en un autre."
                                    field -> "Les exécutions ont besoin d’une connexion."
                                    else -> "Le prochain tour a besoin d’une connexion."
                                },
                                style = MaterialTheme.typography.bodySmall,
                            )
                            if (connect != null)
                                TextButton(onClick = connect) { Text("Ouvrir les connexions") }
                        }
                    }
                    Surface(
                        shape = ModelCardShape,
                        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            modelLabel,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
                            style = MaterialTheme.typography.titleSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (query.isBlank()) return@Column
                }
                if (!disconnected && (provider == "opencode" || provider == "antigravity"))
                    Surface(
                        shape = RoundedCornerShape(12.dp),
                        color = MaterialTheme.colorScheme.surfaceContainerLow,
                    ) {
                        Explained(
                            "Modèles de vos connexions",
                            if (provider == "antigravity")
                                "Chaque modèle passe par une connexion de son type : clé API Gemini, Google Cloud ou compte Google."
                            else
                                "L’accès dépend de l’offre, du solde et des réglages Privacy du fournisseur. Un modèle affiché peut rester bloqué à l’utilisation.",
                            Modifier.padding(start = 12.dp),
                        ) {
                            Text(
                                "Modèles de vos connexions",
                                Modifier.weight(1f, fill = false),
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    }
                if (acp) Note(ACP_COMPATIBILITY)
                if (refreshError.isNotBlank())
                    Text(
                        refreshError,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                val listScroll = rememberScrollState()
                LaunchedEffect(provider, query) {
                    if (query.isNotBlank()) listScroll.scrollTo(0)
                }
                Column(
                    Modifier.fillMaxWidth()
                        .heightIn(max = 224.dp)
                        .verticalScroll(listScroll)
                        .testTag("model-list")
                ) {
                    val fallback =
                        selectedModel(catalog, "", inheritedModel, provider)?.let {
                            it.displayName.ifBlank { it.model }
                        } ?: inheritedModel
                    if (allowsDefaultModel && defaultEntry == null && query.isBlank())
                        ModelCard(
                            if (hasInheritedModelBadge) {
                                if (field) "Modèle de l’installation"
                                else if (conversationDefault) "Modèle de la conversation"
                                else "Modèle de l’agent"
                            } else "Modèle par défaut",
                            if (hasInheritedModelBadge) {
                                val source =
                                    if (field) "réglage de l’installation"
                                    else if (conversationDefault) "réglage de la conversation"
                                    else "réglage de l’agent"
                                fallback.ifBlank { null }?.let { "$it · $source" }
                                    ?: "Suivre le $source"
                            } else
                                fallback
                                    .ifBlank { null }
                                    ?.let { "$it · choisi par ${providerLabel(provider)}" }
                                    ?: "Suivre le réglage par défaut ${deProvider(provider)}",
                            model.isBlank(),
                            enabled,
                            badge = if (!hasInheritedModelBadge) "Recommandé" else "",
                        ) {
                            if (model.isNotBlank()) {
                                onReasoningIntent(ResumeReasoningIntent.Untouched)
                                change("", "")
                            }
                        }
                    models.forEach { item ->
                        val isDefaultChoice = item == defaultEntry
                        val isSelected = selectedRow(item)
                        val routes = visibleRoutes(item)
                        val engine = modelEngine(provider, item.description)
                        val cardTitle =
                            if (
                                item.model == "default" &&
                                    (item.displayName.isBlank() ||
                                        item.displayName.startsWith("Default"))
                            )
                                "Modèle par défaut"
                            else item.displayName.ifBlank { item.model }
                        val cardBadge =
                            when {
                                isDefaultChoice && hasInheritedModelBadge -> inheritedBadge
                                item.isDefault || item == redundantClaudeDefault?.second ->
                                    if (provider == "opencode" || provider == "antigravity")
                                        "Défaut du fournisseur"
                                    else "Recommandé"
                                else -> ""
                            }
                        ModelCard(
                            cardTitle,
                            routes
                                .takeIf { it.isNotEmpty() }
                                ?.joinToString(", puis ", "Via ") { it.providerName }
                                ?: engine?.label
                                ?: item.description,
                            isSelected,
                            enabled,
                            badge = cardBadge,
                            engine = engine,
                        ) {
                            chooseRow(item)
                        }
                    }
                    if (query.isNotBlank())
                        otherResults.forEach { (value, item) ->
                            val engine = modelEngine(value, item.description)
                            ModelCard(
                                item.displayName.ifBlank { item.model },
                                engine?.label ?: providerLabel(value),
                                false,
                                enabled,
                                engine = engine,
                            ) {
                                pendingResult = value to item.model
                                finishSearch()
                                changeProvider?.invoke(value)
                            }
                        }
                    if (
                        query.isNotBlank() &&
                            (searchCandidates.any { verified[it] == false } ||
                                searchAgents.any {
                                    searched[it] == false ||
                                        catalogs?.get(it)?.stale == true ||
                                        !catalogs?.get(it)?.error.isNullOrBlank()
                                })
                    )
                        Text(
                            "Certains résultats peuvent manquer.",
                            style = MaterialTheme.typography.bodySmall,
                        )
                    val awaitingAvailability =
                        refreshCatalog != null && searchCandidates.any { it !in verified }
                    val awaitingInventory =
                        searchCatalog != null && searchAgents.any { it !in searched }
                    if (
                        query.isNotBlank() &&
                            (awaitingAvailability ||
                                awaitingInventory ||
                                (refreshing && !disconnected))
                    )
                        Text("Recherche en cours…", style = MaterialTheme.typography.bodySmall)
                    else if (models.isEmpty() && otherResults.isEmpty() && query.isNotBlank())
                        Text(
                            "Aucun modèle trouvé.",
                            Modifier.fillMaxWidth()
                                .padding(vertical = 12.dp)
                                .wrapContentWidth(Alignment.CenterHorizontally),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    if (query.isBlank() && model.isNotBlank() && explicitMatch == null)
                        ModelCard(
                            model,
                            "Modèle enregistré · absent du catalogue",
                            true,
                            enabled,
                        ) {}
                }
                if (disconnected) return@Column
                val item = visible.find(::selectedRow)
                if (
                    item != null ||
                        (allowsDefaultModel && model.isBlank()) ||
                        (model.isNotBlank() && explicitMatch == null)
                ) {
                    HorizontalDivider()
                    if (query.isNotBlank())
                        Text(modelLabel, style = MaterialTheme.typography.labelLarge)
                    if (item != null) {
                        val isDefaultChoice = item == defaultEntry
                        val routes = visibleRoutes(item)
                        if (field && isDefaultChoice && defaultPinModel.isNotBlank()) {
                            Row(
                                Modifier.fillMaxWidth()
                                    .heightIn(min = 48.dp)
                                    .toggleable(
                                        value = model.isBlank(),
                                        enabled = enabled,
                                        role = Role.Switch,
                                    ) { follow ->
                                        onReasoningIntent(ResumeReasoningIntent.Untouched)
                                        change(if (follow) "" else defaultPinModel, reasoning)
                                    }
                                    .testTag("follow-default-toggle"),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                Text(
                                    followDefaultLabel,
                                    Modifier.weight(1f),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                Switch(
                                    checked = model.isBlank(),
                                    onCheckedChange = null,
                                    enabled = enabled,
                                )
                            }
                            HorizontalDivider(Modifier.padding(vertical = 2.dp))
                        }
                        RouteControl(item, routes, route, enabled) { value ->
                            onReasoningIntent(ResumeReasoningIntent.Untouched)
                            val efforts =
                                (item.route(value)?.supportedReasoningEfforts
                                        ?: item.supportedReasoningEfforts)
                                    .map { it.reasoningEffort }
                            change(
                                value,
                                effectiveEffort.takeIf { it in efforts }.orEmpty(),
                            )
                        }
                    }
                    if (!acp) reasoningFor()
                }
                if (acp && visible.isEmpty()) Note("Aucun modèle disponible pour cette instance.")
                if (!acp && catalog.models.isEmpty())
                    Field(
                        "Nom du modèle",
                        model,
                        {
                            onReasoningIntent(ResumeReasoningIntent.Untouched)
                            change(it, "")
                        },
                        keyboardOptions = InputKeyboards.Literal,
                    )
                if (catalog.stale || catalog.error.isNotBlank())
                    Text(
                        catalog.error.ifBlank {
                            "Catalogue enregistré ; actualisation en attente."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
        }
}

@Composable
private fun PillTrigger(
    provider: String,
    engine: Engine?,
    model: String,
    effort: String,
    speed: String,
    enabled: Boolean,
    summary: String,
    open: () -> Unit,
) {
    Surface(
        onClick = open,
        enabled = enabled,
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceVariant,
        modifier =
            Modifier.testTag("model-picker").semantics {
                contentDescription =
                    "Choisir l’assistant, le modèle, le raisonnement et la vitesse : $summary"
            },
    ) {
        Row(
            Modifier.heightIn(min = 34.dp).padding(start = 8.dp, end = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            ProviderMark(provider, 18.dp, engine = engine)
            Text(
                model,
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (effort.isNotBlank()) {
                Box(
                    Modifier.size(3.dp)
                        .background(MaterialTheme.colorScheme.onSurfaceVariant, CircleShape)
                )
                Text(
                    effortLabel(effort),
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
            if (speed.isNotBlank())
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Icon(
                        SpeedMark,
                        null,
                        Modifier.size(14.dp),
                        tint = MaterialTheme.colorScheme.primary,
                    )
                    Text(
                        speed,
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.primary,
                        maxLines = 1,
                    )
                }
            Icon(
                Icons.Default.KeyboardArrowDown,
                null,
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun FieldTrigger(
    provider: String,
    engine: Engine?,
    model: String,
    effort: String,
    speed: String,
    enabled: Boolean,
    summary: String,
    fallback: Boolean,
    open: () -> Unit,
) {
    Surface(
        onClick = open,
        enabled = enabled,
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier =
            Modifier.fillMaxWidth()
                .testTag(if (fallback) "fallback-model-picker" else "model-picker")
                .semantics {
                    contentDescription =
                        if (fallback)
                            "Choisir l’assistant, le modèle, le raisonnement et la vitesse de secours : $summary"
                        else
                            "Choisir l’assistant, le modèle, le raisonnement et la vitesse : $summary"
                },
    ) {
        Row(
            Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                Modifier.size(40.dp)
                    .background(
                        MaterialTheme.colorScheme.surfaceVariant,
                        RoundedCornerShape(12.dp),
                    ),
                contentAlignment = Alignment.Center,
            ) {
                ProviderMark(provider, 22.dp, engine = engine)
            }
            Column(Modifier.weight(1f)) {
                Text(
                    engine?.label ?: providerLabel(provider),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    model,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                val details =
                    listOfNotNull(
                        effort
                            .ifBlank { null }
                            ?.let { "Raisonnement ${effortLabel(it).lowercase()}" },
                        speed.ifBlank { null }?.let { "vitesse $it" },
                    )
                if (details.isNotEmpty())
                    Text(
                        details.joinToString(" · "),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
            Icon(
                Icons.Default.KeyboardArrowDown,
                null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** Coding-agent tiles two per row, so four agents keep readable labels on a phone. */
@Composable
internal fun ProviderTiles(
    tiles: List<Pair<String, String>>,
    tile: @Composable (String, String, Modifier) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        tiles.chunked(2).forEach { row ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.height(IntrinsicSize.Min),
            ) {
                row.forEach { (value, detail) ->
                    tile(value, detail, Modifier.weight(1f).fillMaxHeight())
                }
                if (row.size == 1) Spacer(Modifier.weight(1f))
            }
        }
    }
}

/** Agents without an account that can run, pointing to Connections when the viewer may open it. */
@Composable
private fun UnconnectedAgents(providers: List<String>, openConnections: (() -> Unit)?) {
    Row(
        Modifier.fillMaxWidth()
            .testTag("unconnected-agents")
            .semantics(mergeDescendants = true) {}
            .border(1.dp, MaterialTheme.colorScheme.outlineVariant, RoundedCornerShape(14.dp))
            .padding(start = 14.dp, end = 4.dp, top = 4.dp, bottom = 4.dp)
            .heightIn(min = 44.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        providers.forEach {
            ProviderMark(it, 18.dp, MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Text(
            providers.joinToString(", ") { providerLabel(it) },
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.weight(1f),
        )
        if (openConnections != null) TextButton(onClick = openConnections) { Text("Connecter") }
        else
            Text(
                "Non connecté",
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(end = 10.dp),
            )
    }
}

@Composable
internal fun ProviderTile(
    provider: String,
    detail: String,
    selected: Boolean,
    enabled: Boolean,
    modifier: Modifier,
    connectionRequired: Boolean = false,
    engine: Engine? = null,
    label: String? = null,
    choose: () -> Unit,
) {
    val accent = if (provider == "claude") ClaudeTint else MaterialTheme.colorScheme.primary
    val border by
        animateColorAsState(
            if (selected) accent else MaterialTheme.colorScheme.outlineVariant,
            label = "provider-border",
        )
    Surface(
        selected = selected,
        onClick = choose,
        enabled = enabled,
        shape = RoundedCornerShape(16.dp),
        color = if (selected) accent.copy(alpha = 0.1f) else MaterialTheme.colorScheme.surface,
        border = BorderStroke(if (selected) 1.5.dp else 1.dp, border),
        modifier = modifier,
    ) {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            ProviderMark(provider, 26.dp, engine = engine)
            Text(
                label ?: engine?.label ?: providerLabel(provider),
                style = MaterialTheme.typography.titleSmall,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center,
            )
            Text(
                detail,
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center,
            )
            if (connectionRequired)
                Text(
                    "Connexion requise",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.error,
                    textAlign = TextAlign.Center,
                )
        }
    }
}

@Composable
private fun ModelCard(
    title: String,
    description: String,
    selected: Boolean,
    enabled: Boolean,
    badge: String = "",
    engine: Engine? = null,
    choose: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val requester = remember { BringIntoViewRequester() }
    LaunchedEffect(selected, title) {
        if (selected) requester.bringIntoView()
    }
    Surface(
        shape = ModelCardShape,
        color = if (selected) colors.primaryContainer else colors.surface,
        contentColor = colors.onSurface,
        modifier = Modifier.fillMaxWidth().bringIntoViewRequester(requester),
    ) {
        Row(
            Modifier.fillMaxWidth()
                .heightIn(min = 48.dp)
                .selectable(
                    selected = selected,
                    enabled = enabled,
                    role = Role.RadioButton,
                    onClick = choose,
                )
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (engine != null) ProviderMark(ACP, engine = engine)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.Center,
                ) {
                    Text(title, style = MaterialTheme.typography.titleSmall)
                    if (badge.isNotBlank())
                        Text(
                            badge,
                            Modifier.background(colors.primary.copy(alpha = 0.12f), CircleShape)
                                .padding(horizontal = 8.dp, vertical = 1.dp),
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.primary,
                        )
                }
                if (description.isNotBlank())
                    Text(
                        description,
                        style = MaterialTheme.typography.bodySmall,
                        color = colors.onSurfaceVariant,
                        maxLines = if (selected) 4 else 2,
                        overflow = TextOverflow.Ellipsis,
                    )
            }
            if (selected)
                Box(
                    Modifier.size(24.dp).background(colors.primary, CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        Icons.Default.Check,
                        null,
                        Modifier.size(16.dp),
                        tint = colors.onPrimary,
                    )
                }
        }
    }
}

/** Auto, or one provider for a model several connected providers offer. */
@Composable
private fun RouteControl(
    item: CodingAgentModel,
    routes: List<ModelRoute>,
    pinned: ModelRoute?,
    enabled: Boolean,
    change: (String) -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    if (routes.size == 1) {
        Text(
            "Via ${routes.single().providerName} · ${billingLabel(routes.single().billing)}",
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
        )
        return
    }
    if (routes.isEmpty()) return
    Row(verticalAlignment = Alignment.CenterVertically) {
        Explained(
            "Connexion",
            if (pinned != null)
                "Uniquement sur ${pinned.providerName}. Si sa limite est atteinte, l’exécution attend."
            else
                "Essaie ${routes.joinToString(", puis ") { it.providerName }}, dans l’ordre de vos connexions.",
            Modifier.weight(1f),
        ) {
            Text(
                "Connexion",
                style = MaterialTheme.typography.labelMedium,
                color = colors.onSurfaceVariant,
            )
        }
        Text(
            pinned?.providerName ?: "Auto",
            style = MaterialTheme.typography.titleSmall,
            color = colors.primary,
        )
    }
    FlowRow(
        Modifier.testTag("model-routes"),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        EffortChip("Auto", pinned == null, enabled) { change(item.model) }
        routes.forEach { route ->
            EffortChip(
                "${route.providerName} · ${billingLabel(route.billing)}",
                pinned?.model == route.model,
                enabled,
            ) {
                change(route.model)
            }
        }
    }
    Text(
        if (pinned != null) "Attend si la limite est atteinte."
        else "Dans l’ordre de vos connexions.",
        style = MaterialTheme.typography.bodySmall,
        color = colors.onSurfaceVariant,
    )
    HorizontalDivider(Modifier.padding(vertical = 2.dp))
}

@Composable
private fun ModelSettingHeading(
    label: String,
    value: String,
    defaultNote: String?,
    help: String? = null,
) {
    val colors = MaterialTheme.colorScheme
    Row(verticalAlignment = Alignment.CenterVertically) {
        Explained(label, help, Modifier.weight(1f)) {
            Text(
                label,
                style = MaterialTheme.typography.labelLarge,
                color = colors.onSurfaceVariant,
            )
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                value,
                style = MaterialTheme.typography.titleMedium,
                color = colors.primary,
            )
            if (defaultNote != null)
                Text(
                    "· $defaultNote",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant,
                )
        }
    }
}

@Composable
internal fun ReasoningControl(
    model: CodingAgentModel?,
    value: String,
    default: String,
    enabled: Boolean,
    onIntent: (ResumeReasoningIntent) -> Unit = {},
    hasExplicitModelSelection: Boolean = model != null,
    defaultNote: String = "défaut",
    change: (String) -> Unit,
) {
    val order =
        listOf("none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "persistent")
    val efforts =
        model
            ?.supportedReasoningEfforts
            .orEmpty()
            .distinctBy { it.reasoningEffort }
            .sortedBy {
                order.indexOf(it.reasoningEffort).let { rank ->
                    if (rank < 0) Int.MAX_VALUE else rank
                }
            }
    val hasKnownDefault = default.isNotBlank() && efforts.any { it.reasoningEffort == default }
    // When the model's default effort is unknown, include "Par défaut" as stop 0 so the slider
    // does not sit falsely on the lowest effort level.
    val stops =
        if (!hasKnownDefault && efforts.isNotEmpty())
            listOf(ReasoningOption(reasoningEffort = "", description = "")) + efforts
        else efforts
    val effective = pickerAppliedReasoning(model, value, default)
    val index =
        if (!hasKnownDefault && value.isBlank() && stops.isNotEmpty()) 0
        else stops.indexOfFirst { it.reasoningEffort == effective }
    val defaultIndex =
        if (hasKnownDefault) stops.indexOfFirst { it.reasoningEffort == default }
        else if (stops.isNotEmpty()) 0 else -1
    val unsupported = value.isNotBlank() && efforts.none { it.reasoningEffort == value }
    val haptic = LocalHapticFeedback.current
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val colors = MaterialTheme.colorScheme
    ModelSettingHeading(
        "Raisonnement",
        effortLabel(effective),
        defaultNote.takeIf { hasKnownDefault && value.isBlank() },
    )
    if (stops.size > 1) {
        val primary = colors.primary
        val track = colors.surfaceContainerHighest
        val idle = colors.onSurfaceVariant.copy(alpha = 0.45f)
        Slider(
            value = index.coerceAtLeast(0).toFloat(),
            onValueChange = { position ->
                val next = stops[position.roundToInt().coerceIn(stops.indices)].reasoningEffort
                val choosesDefault = next.isBlank() || (hasKnownDefault && next == default)
                if (choosesDefault) {
                    onIntent(
                        if (hasExplicitModelSelection) ResumeReasoningIntent.ModelDefault
                        else ResumeReasoningIntent.Untouched
                    )
                    if (value.isNotBlank()) {
                        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        change("")
                    }
                } else {
                    onIntent(ResumeReasoningIntent.Effort(next))
                    if (next != effective || value.isBlank()) {
                        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        change(next)
                    }
                }
            },
            enabled = enabled,
            valueRange = 0f..stops.lastIndex.toFloat(),
            steps = stops.size - 2,
            modifier =
                Modifier.fillMaxWidth().height(52.dp).testTag("reasoning-slider").semantics {
                    contentDescription = "Effort de raisonnement"
                    stateDescription =
                        if (index < 0) "Choisir un niveau" else effortLabel(effective)
                },
            thumb = {
                Box(
                    Modifier.size(34.dp)
                        .shadow(3.dp, CircleShape)
                        .background(Color.White, CircleShape)
                )
            },
            track = { state ->
                Canvas(Modifier.fillMaxWidth().height(40.dp)) {
                    // Slider lays out the track between the centers of the 34 dp thumb.
                    // Extend its capsule beneath the thumb at both ends so dots and stops align.
                    val radius = size.height / 2
                    val inset = 20.dp.toPx()
                    val fraction = state.value / stops.lastIndex
                    scale(scaleX = if (rtl) -1f else 1f, scaleY = 1f) {
                        drawRoundRect(
                            track,
                            topLeft = Offset(-inset, 0f),
                            size = Size(size.width + 2 * inset, size.height),
                            cornerRadius = CornerRadius(radius),
                        )
                        drawRoundRect(
                            primary,
                            topLeft = Offset(-inset, 0f),
                            size = Size(2 * inset + size.width * fraction, size.height),
                            cornerRadius = CornerRadius(radius),
                        )
                        stops.indices.forEach { step ->
                            val center = Offset(size.width * step / stops.lastIndex, radius)
                            val active = step <= state.value
                            if (step == defaultIndex) {
                                drawCircle(
                                    if (active) Color.White.copy(alpha = 0.7f)
                                    else primary.copy(alpha = 0.7f),
                                    4.5.dp.toPx(),
                                    center,
                                )
                            } else {
                                drawCircle(
                                    if (active) Color.White.copy(alpha = 0.4f) else idle,
                                    3.dp.toPx(),
                                    center,
                                )
                            }
                        }
                    }
                }
            },
        )
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(
                effortLabel(stops.first().reasoningEffort),
                style = MaterialTheme.typography.labelSmall,
                color = colors.onSurfaceVariant,
            )
            Text(
                effortLabel(stops.last().reasoningEffort),
                style = MaterialTheme.typography.labelSmall,
                color = colors.onSurfaceVariant,
            )
        }
    } else if (efforts.size == 1) {
        val only = efforts.single().reasoningEffort
        EffortChip(effortLabel(only), value == only || value.isBlank(), enabled) {
            onIntent(
                if (hasExplicitModelSelection) ResumeReasoningIntent.ModelDefault
                else ResumeReasoningIntent.Untouched
            )
            change("")
        }
    }
    if (index >= 0 && stops[index].description.isNotBlank())
        Text(
            stops[index].description,
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
        )
    if (model == null)
        Text(
            "Catalogue indisponible pour ce modèle. Le réglage enregistré est conservé.",
            style = MaterialTheme.typography.bodySmall,
        )
    else if (unsupported) {
        Text(
            "Ce niveau n’est pas proposé par le modèle. Choisissez un niveau disponible ou le réglage par défaut.",
            style = MaterialTheme.typography.bodySmall,
            color = colors.error,
        )
        EffortChip(
            "Revenir au défaut${if (default.isNotBlank()) " · ${effortLabel(default)}" else ""}",
            false,
            enabled,
            Modifier.testTag("reasoning-default"),
        ) {
            onIntent(
                if (hasExplicitModelSelection) ResumeReasoningIntent.ModelDefault
                else ResumeReasoningIntent.Untouched
            )
            change("")
        }
    } else if (efforts.isEmpty())
        Text(
            "Ce modèle ne propose pas de réglage du raisonnement.",
            style = MaterialTheme.typography.bodySmall,
        )
}

// Lucide "gauge" (ISC), the web app's speed icon.
private val SpeedMark by lazy {
    ImageVector.Builder("Speed", 24.dp, 24.dp, 24f, 24f)
        .addPath(
            addPathNodes("m12 14l4-4M3.34 19a10 10 0 1 1 17.32 0"),
            stroke = SolidColor(Color.Black),
            strokeLineWidth = 2f,
            strokeLineCap = androidx.compose.ui.graphics.StrokeCap.Round,
            strokeLineJoin = androidx.compose.ui.graphics.StrokeJoin.Round,
        )
        .build()
}

/**
 * Codex's speeds for the chosen model, independent of the reasoning level. The usage wording is
 * Codex's own description of each tier; OpenAI's page explains the plan and credit rates.
 */
@Composable
private fun SpeedControl(
    model: CodingAgentModel?,
    knownTiers: List<ServiceTier>,
    value: String,
    inherited: String,
    defaultLabel: String,
    enabled: Boolean,
    change: (String) -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val tiers = model?.serviceTiers.orEmpty()
    val current = effectiveSpeed(value, inherited)
    val offered = offersSpeed(model, current)
    val applied = if (offered) current else STANDARD_SPEED
    val tier = tiers.find { it.id == applied }
    val defaultSpeedValue = effectiveSpeed("", inherited)
    val hasKnownDefaultSpeed =
        defaultSpeedValue == STANDARD_SPEED || tiers.any { it.id == defaultSpeedValue }
    val unsupportedSpeed =
        value.isNotBlank() && value != STANDARD_SPEED && tiers.none { it.id == value }

    @Composable
    fun SpeedOption(id: String, label: String) {
        val isDefault = id == defaultSpeedValue
        EffortChip(
            label,
            value == id || (value.isBlank() && isDefault),
            enabled,
            if (isDefault) Modifier.testTag("speed-default") else Modifier,
        ) {
            change(if (isDefault) "" else id)
        }
    }

    HorizontalDivider(Modifier.padding(vertical = 2.dp))
    ModelSettingHeading(
        "Vitesse",
        speedLabel(applied, knownTiers),
        defaultLabel.takeIf { value.isBlank() && offered },
        help =
            when {
                !offered ->
                    "Le catalogue de Codex ne liste pas la vitesse ${speedLabel(current, knownTiers)} pour ce modèle : ses tours passeront sans doute en Standard ; chaque tour l’indique."
                tier?.limited == true ->
                    "Tous vos comptes Codex ne la confirment pas ; les exécutions privilégient un compte qui la confirme. Chaque tour indique s’il passe en Standard ou si Codex ne peut pas confirmer la vitesse."
                else -> null
            },
    )
    FlowRow(
        Modifier.testTag("speed-options").semantics { contentDescription = "Vitesse" },
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (!hasKnownDefaultSpeed)
            EffortChip(
                "${defaultLabel.replaceFirstChar { it.uppercase() }} · ${speedLabel(defaultSpeedValue, knownTiers)}",
                value.isBlank(),
                enabled,
                Modifier.testTag("speed-default"),
            ) {
                change("")
            }
        SpeedOption(STANDARD_SPEED, "Standard")
        tiers.forEach { option -> SpeedOption(option.id, option.name.ifBlank { option.id }) }
        if (unsupportedSpeed) EffortChip(speedLabel(value, knownTiers), true, false) {}
    }
    if (!offered)
        Text(
            "Vitesse ${speedLabel(current, knownTiers)} non listée, sans doute Standard.",
            style = MaterialTheme.typography.bodySmall,
            color = colors.tertiary,
        )
    else if (tier != null) {
        Text(
            listOfNotNull(
                    tier.description.ifBlank { "Vitesse ${tier.name}" },
                    "Non confirmée par tous vos comptes Codex".takeIf { tier.limited },
                )
                .joinToString(" · "),
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
        )
        SpeedUsageLink()
    } else
        Text(
            "Vitesse et consommation standard de Codex.",
            style = MaterialTheme.typography.bodySmall,
            color = colors.onSurfaceVariant,
        )
}

@Composable
internal fun SpeedUsageLink() {
    val context = LocalContext.current
    var failed by remember { mutableStateOf(false) }
    TextButton(
        onClick = { failed = runCatching { browse(context, SPEED_USAGE_URL) }.isFailure },
        contentPadding = PaddingValues(0.dp),
    ) {
        Text("Consommation selon votre offre", style = MaterialTheme.typography.bodySmall)
    }
    if (failed) {
        Text("Impossible d’ouvrir le navigateur.", color = MaterialTheme.colorScheme.error)
        CopyButton("Copier le lien", SPEED_USAGE_URL)
    }
}

@Composable
private fun EffortChip(
    label: String,
    selected: Boolean,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    choose: () -> Unit,
) {
    FilterChip(
        selected = selected,
        onClick = choose,
        enabled = enabled,
        label = { Text(label) },
        leadingIcon =
            if (selected) ({ Icon(Icons.Default.Check, null, Modifier.size(16.dp)) }) else null,
        shape = CircleShape,
        modifier = modifier,
    )
}
