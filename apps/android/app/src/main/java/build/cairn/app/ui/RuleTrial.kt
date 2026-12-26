package build.cairn.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.collapse
import androidx.compose.ui.semantics.expand
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleTrial
import build.cairn.contracts.HookRuleTrialAction
import build.cairn.contracts.TryHookRuleOutput
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

/** What an action would do, and with which words once they are known. */
internal fun trialAction(action: HookRuleTrialAction, names: FlowNames): Pair<String, String?> {
    val input = action.input
    return when (action.kind) {
        "startAgent" ->
            buildString {
                append("Démarrer une conversation avec ${names.agent(action.agentId.orEmpty())}")
                if (input.text("ifBound") == "steer") append(", ou continuer celle de la même clé")
            } to input.text("prompt")
        "callTool" -> {
            val call =
                ruleObject(
                    "instanceId" to action.instanceId?.let(::JsonPrimitive),
                    "tool" to JsonPrimitive(action.tool.orEmpty()),
                )
            "${toolTitle(call)} avec ${names.tool(call)}" to listed(input)
        }
        "steerConversation" -> "Envoyer un message à une conversation" to input.text("message")
        "cancelConversation" -> "Arrêter le travail d’une conversation" to null
        "answerQuestion" ->
            "Répondre à la question d’une conversation" to
                told((input as? JsonObject)?.get("answer"))
        "storeValue" -> "Retenir une valeur" to told(input)
        "wait" -> "Attendre ${waitWords((input as? JsonPrimitive)?.doubleOrNull ?: 0.0)}" to null
        else -> action.kind to null
    }
}

private fun told(value: JsonElement?): String =
    if (value is JsonPrimitive && value.isString) value.content else value.toString()

private fun listed(input: JsonElement?): String =
    (input as? JsonObject)?.entries?.joinToString("\n") { (name, value) ->
        "$name : ${told(value)}"
    } ?: told(input)

private val telling =
    listOf(
        "title",
        "subject",
        "text",
        "content",
        "body",
        "message",
        "name",
        "branch",
        "tag",
        "label",
        "snippet",
        "emoji",
    )

/** The words that tell an event from another one of its hook. */
internal fun eventWords(payload: JsonElement?): String {
    val fields = payload as? JsonObject ?: return ""
    fun words(value: JsonElement?) =
        (value as? JsonPrimitive)?.takeIf { it.isString && it.content.isNotBlank() }?.content
    val text =
        telling.firstNotNullOfOrNull { words(fields[it]) }
            ?: fields.values.firstNotNullOfOrNull(::words)
    return text.orEmpty().trim().replace(Regex("\\s+"), " ").take(200)
}

/** The installation stops a trial there, though the rule would go on. */
private const val MOST_ACTIONS = 50

private val HookRuleTrial.cut
    get() = actions.size >= MOST_ACTIONS

/** What the event would lead to after the actions told, once open. */
internal fun trialRest(trial: HookRuleTrial): String =
    when {
        !trial.continues -> ""
        trial.outcome == "unknown" ->
            "La règle cherche d’abord une conversation, ou un résultat que rien ne donne avant de l’exécuter."
        trial.cut -> "Seules ses $MOST_ACTIONS premières actions sont montrées."
        else -> "La suite dépend du résultat réel."
    }

/** What the event would lead to, in one sentence. */
internal fun trialOutcome(trial: HookRuleTrial, names: FlowNames): String =
    when (trial.outcome) {
        "acts" ->
            trial.actions.joinToString(", puis ") { trialAction(it, names).first } +
                if (trial.continues && !trial.cut) ", puis selon le résultat" else ""
        "unknown" -> "Cela dépend de ce que l’essai ne connaît pas"
        "overlap" -> "Elle la passerait : une conversation de la règle travaille encore"
        "failed" -> "Elle échouerait"
        else -> "Elle ne ferait rien"
    }

/** How many events were tried, or why there were none. */
internal fun trialSummary(tried: TryHookRuleOutput, trigger: String?): String =
    when {
        trigger == "clock" && tried.trials.isEmpty() && tried.truncated -> "Aucune date essayée"
        trigger == "clock" && tried.trials.isEmpty() -> "Cette programmation n’a plus de date."
        trigger == "clock" -> plural(tried.trials.size, "date essayée", "dates essayées")
        tried.trials.isEmpty() && (tried.withheld > 0 || tried.truncated) ->
            "Aucun événement essayé"
        tried.trials.isNotEmpty() ->
            plural(tried.trials.size, "événement essayé", "événements essayés")
        trigger == "cairn" ->
            "Aucun événement de ce type n’a été gardé. Cairn ne les garde que si une règle du même créateur en a fait quelque chose."
        else ->
            "Aucun événement de ce type n’a été gardé. Cairn garde les 20 derniers de chaque service connecté, pendant sept jours : envoyez-en un, puis réessayez."
    }

/**
 * What a rule would do with the latest events, before it is enabled. No action is run. [definition]
 * is the checked one, null while it has a problem.
 */
@Composable
internal fun RuleTrial(
    api: CairnApi,
    ruleId: String,
    definition: JsonObject?,
    catalog: HookRuleCatalog?,
    agentName: (String) -> String,
) {
    val scope = rememberCoroutineScope()
    // What the previous version would do says nothing of this one.
    var output by remember(definition) { mutableStateOf<TryHookRuleOutput?>(null) }
    var error by remember(definition) { mutableStateOf("") }
    var expanded by remember(definition) { mutableIntStateOf(-1) }
    var trying by remember(definition) { mutableStateOf(false) }
    var request by remember { mutableStateOf<Job?>(null) }
    // Its question is gone: it gives its place on the installation back.
    DisposableEffect(definition) { onDispose { request?.cancel() } }
    val current by androidx.compose.runtime.rememberUpdatedState(definition)
    val trigger = definition.obj("trigger")
    val clock = trigger.text("type") == "clock"
    val names = remember(catalog, agentName) { FlowNames(agentName, catalog) }

    fun attempt() {
        val asked = definition ?: return
        if (trying) return
        trying = true
        error = ""
        request = scope.launch {
            try {
                val tried: TryHookRuleOutput =
                    api.send(
                        "POST",
                        "/hook-rules/try",
                        ruleObject(
                            "definition" to asked,
                            "ruleId" to ruleId.ifBlank { null }?.let(::JsonPrimitive),
                        ),
                    )
                if (current != asked) return@launch
                output = tried
                expanded = -1
                Analytics.track(
                    "rule_tried",
                    mapOf(
                        "is_schedule" to clock,
                        "event_count" to tried.trials.size,
                        "acting_count" to tried.trials.count { it.outcome == "acts" },
                    ),
                )
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (current != asked) return@launch
                output = null
                error =
                    if (e is ApiException && e.status == 404 && e.message != "Rule not found")
                        "Mettez cette installation à jour pour essayer les règles."
                    else e.message.orEmpty().ifBlank { "L’essai n’a pas abouti." }
            } finally {
                trying = false
            }
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        SignalSection("Essayer")
        Note(
            if (clock)
                "Voyez ce qu’elle ferait à ses prochaines dates. Aucune action n’est exécutée."
            else "Voyez ce qu’elle ferait des derniers événements. Aucune action n’est exécutée."
        )
        // It stays enabled while it tries, so it keeps the keyboard.
        OutlinedButton(::attempt, enabled = definition != null) {
            Text(
                when {
                    trying -> "Essai…"
                    output != null -> "Essayer à nouveau"
                    clock -> "Essayer les prochaines dates"
                    else -> "Essayer les derniers événements"
                }
            )
        }
        // One text that changes, so that a screen reader reads each answer out.
        val told =
            when {
                trying -> "Essai en cours…"
                error.isNotEmpty() -> error
                else -> output?.let { trialSummary(it, trigger.text("type")) }.orEmpty()
            }
        if (told.isNotEmpty())
            Text(
                told,
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color =
                    if (error.isNotEmpty() && !trying) MaterialTheme.colorScheme.error
                    else MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall,
            )
        val tried = output ?: return@Column
        Column {
            tried.trials.forEachIndexed { index, trial ->
                if (index > 0) RowDivider(52.dp)
                Trial(
                    trial,
                    names,
                    if (clock) clockTimeFormatter(trigger.text("timezone"))(trial.event.receivedAt)
                    else relativeStamp(trial.event.receivedAt),
                    showEvent = !clock,
                    open = expanded == index,
                ) {
                    expanded = if (expanded == index) -1 else index
                }
            }
        }
        if (tried.withheld > 0) {
            val agent = agentName(definition.text("executionAgentId"))
            Note(
                if (trigger.text("type") == "cairn")
                    if (tried.withheld == 1L)
                        "1 événement est laissé de côté : sa conversation n’existe plus, ou son agent n’est plus ouvert au créateur de la règle."
                    else
                        "${tried.withheld} événements sont laissés de côté : leurs conversations n’existent plus, ou leur agent n’est plus ouvert au créateur de la règle."
                else if (tried.withheld == 1L)
                    "1 événement est laissé de côté : $agent ne peut pas le recevoir, ou Cairn n’a pas pu le vérifier."
                else
                    "${tried.withheld} événements sont laissés de côté : $agent ne peut pas les recevoir, ou Cairn n’a pas pu le vérifier."
            )
        }
        if (tried.truncated)
            Note(
                "Des ${if (clock) "dates sont laissées" else "événements sont laissés"} de côté : tout essayer prend trop de temps, ou donne trop à montrer."
            )
        if (tried.trials.isNotEmpty())
            Note(
                "Chaque action est supposée réussir. Les conversations et les valeurs retenues sont lues telles qu’elles sont maintenant. Les limites par heure et les refus d’un outil ne sont pas prévus."
            )
    }
}

@Composable
private fun Trial(
    trial: HookRuleTrial,
    names: FlowNames,
    stamp: String,
    showEvent: Boolean,
    open: Boolean,
    toggle: () -> Unit,
) {
    val (icon, tint) = mark(trial.outcome)
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SignalRow(
            trialOutcome(trial, names),
            listOf(stamp, if (showEvent) eventWords(trial.event.payload) else "")
                .filter { it.isNotBlank() }
                .joinToString(" · "),
            Modifier.semantics {
                if (open)
                    collapse {
                        toggle()
                        true
                    }
                else
                    expand {
                        toggle()
                        true
                    }
            },
            leading = { RowMark(icon, tint) },
            trailing = {
                Icon(
                    if (open) CairnIcons.Up else CairnIcons.Down,
                    null,
                    Modifier.size(18.dp),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            },
            onClick = toggle,
        )
        if (!open) return@Column
        Column(
            Modifier.fillMaxWidth().padding(start = 52.dp, bottom = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            trial.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            trial.actions.forEach { action ->
                val (title, detail) = trialAction(action, names)
                if (trial.actions.size > 1 || trial.outcome == "failed")
                    Text(
                        action.label.takeUnless { it.isBlank() || it == action.kind } ?: title,
                        style = MaterialTheme.typography.labelLarge,
                    )
                if (!detail.isNullOrBlank())
                    Text(detail, style = MaterialTheme.typography.bodyMedium)
            }
            trialRest(trial).takeIf { it.isNotEmpty() }?.let { Note(it) }
            RuleDataDisclosure(
                if (showEvent) "Événement reçu" else "Ce qu’elle reçoit",
                trial.event.payload,
            )
        }
    }
}

@Composable
private fun mark(outcome: String): Pair<ImageVector, Color> =
    when (outcome) {
        "acts" -> CairnIcons.Check to MaterialTheme.colorScheme.primary
        "failed" -> CairnIcons.Close to MaterialTheme.colorScheme.error
        else -> CairnIcons.Pause to MaterialTheme.colorScheme.onSurfaceVariant
    }
