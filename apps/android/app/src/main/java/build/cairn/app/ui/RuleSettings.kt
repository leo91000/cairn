package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleTrigger
import java.time.ZoneId
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*

/**
 * The usual settings of a rule as fields. Each one is written into the JSON kept under « Avancé »,
 * which stays the draft: what cannot be read there is never replaced.
 */
@Composable
internal fun RuleSettings(
    draft: RuleHandlerDraft,
    catalog: HookRuleCatalog,
    change: (RuleHandlerDraft) -> Unit,
) {
    val trigger = remember(draft.trigger) { readJson(draft.trigger) }
    val hooks =
        remember(catalog) {
            catalog.hooks
                .filter { it.trigger !is HookRuleTrigger.C }
                .map { wireJson.encodeToJsonElement(it.trigger).jsonObject }
                .associateBy(::triggerKey)
        }
    val names =
        remember(hooks, catalog) {
            listOf("clock" to "Selon un horaire") +
                hooks.map { (key, hook) ->
                    key to describeTrigger(hook, catalog).let { "${it.first} · ${it.second}" }
                }
        }
    val current = trigger?.let(::triggerKey).orEmpty()
    // What the schedule fields wrote themselves; anything else starts them again.
    var written by rememberSaveable { mutableStateOf(draft.trigger) }
    var generation by rememberSaveable { mutableIntStateOf(0) }
    LaunchedEffect(draft.trigger) {
        if (draft.trigger == written) return@LaunchedEffect
        written = draft.trigger
        generation++
    }

    Column {
        PickRow(
            "Quand",
            names.firstOrNull { it.first == current }?.second
                ?: if (trigger == null || trigger.text("hook").isBlank())
                    "Choisir ce qui lance la règle"
                else "Un événement qui n’est plus disponible",
            names,
            {
                RowMark(if (current == "clock") CairnIcons.Clock else CairnIcons.Bolt)
            },
        ) { key ->
            if (key == current) return@PickRow
            val chosen =
                if (key == "clock")
                    wireJson.encodeToString<HookRuleTrigger>(
                        HookRuleTrigger.C(cron = "0 9 * * *", timezone = ZoneId.systemDefault().id)
                    )
                else hooks.getValue(key).toString()
            change(draft.copy(trigger = chosen))
        }
        RowDivider()
        val agents = catalog.agents.map { it.agentId to it.name }
        val agent = agents.firstOrNull { it.first == draft.agent }?.second
        PickRow(
            "Agent d’exécution",
            agent
                ?: if (draft.agent.isBlank()) "Choisir un agent"
                else "Un agent qui n’est plus disponible",
            agents,
            {
                if (agent != null) AgentAvatar(agent, draft.agent, 40.dp)
                else RowMark(CairnIcons.Orbit)
            },
        ) {
            change(draft.copy(agent = it))
        }
    }

    val clock =
        remember(draft.trigger) {
            trigger
                ?.takeIf { current == "clock" }
                ?.let { runCatching { wireJson.decodeFromJsonElement<HookRuleTrigger>(it) } }
                ?.getOrNull() as? HookRuleTrigger.C
        }
    if (clock != null)
        Surface(
            shape = RoundedCornerShape(24.dp),
            color = MaterialTheme.colorScheme.surface,
            border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        ) {
            Column(
                Modifier.fillMaxWidth().padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                key(generation) {
                    ClockScheduleFields(clock) {
                        written = wireJson.encodeToString<HookRuleTrigger>(it)
                        change(draft.copy(trigger = written))
                    }
                }
            }
        }

    val settings = remember(draft.options) { readJson(draft.options) }
    if (settings == null) {
        Text(
            "Les paramètres avancés ne sont pas un JSON valide.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
        )
        return
    }
    OutlinedTextField(
        settings.text("description"),
        { change(draft.with(settings, "description" to JsonPrimitive(it))) },
        Modifier.fillMaxWidth(),
        label = { Text("Description") },
        keyboardOptions = InputKeyboards.Sentences,
        maxLines = 4,
    )
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        val limits = settings.obj("limits").orEmpty()
        for ((key, label) in ruleLimits) OutlinedTextField(
            limits.text(key),
            { typed ->
                // What is not a number yet stays in the draft: it blocks saving, and is not lost.
                val value = typed.toIntOrNull()?.let(::JsonPrimitive) ?: JsonPrimitive(typed)
                change(draft.with(settings, "limits" to limits.patch(key to value)))
            },
            Modifier.weight(1f).testTag("rule-limit-$key"),
            label = { Text(label) },
            isError = limits.text(key).toIntOrNull() == null,
            keyboardOptions = InputKeyboards.Number,
            singleLine = true,
        )
    }
}

private val ruleLimits =
    listOf(
        "triggeringsPerHour" to "Exécutions / heure",
        "conversationsPerHour" to "Conversations / heure",
    )

/** Why a draft cannot be checked yet, before asking the server. */
internal fun incompleteSettings(draft: RuleHandlerDraft): String? {
    if (draft.agent.isBlank())
        return "Choisissez l’agent d’exécution : la règle agit avec ses droits."
    val limits = readJson(draft.options).obj("limits") ?: return null
    val unread = ruleLimits.any { (key) ->
        key in limits &&
            limits[key].let { it !is JsonPrimitive || it.intOrNull == null || it.isString }
    }
    return "Saisissez des nombres entiers pour les limites par heure.".takeIf { unread }
}

private fun readJson(text: String): JsonObject? = runCatching {
    wireJson.parseToJsonElement(text) as? JsonObject
}
    .getOrNull()

/** Words for the main agent, which writes rules: they open a conversation, ready to be sent. */
@Composable
internal fun RuleAskField(label: String, ask: (String) -> Unit) {
    var words by
        rememberSaveable(
            stateSaver =
                Saver<String, String>(
                    save = { protectedComment(it) },
                    restore = { protectedComment(it) },
                )
        ) {
            mutableStateOf("")
        }
    val (input, change) = protectedEditor(words) { words = it }
    fun submit() {
        val text = words.trim()
        if (text.isEmpty()) return
        // The conversation holds them now.
        words = ""
        ask(text)
    }
    OutlinedTextField(
        input,
        change,
        Modifier.fillMaxWidth().testTag("rule-ask"),
        label = { Text(label) },
        shape = RoundedCornerShape(24.dp),
        keyboardOptions = InputKeyboards.Sentences,
        maxLines = 4,
        trailingIcon = {
            IconButton(onClick = ::submit, enabled = words.isNotBlank()) {
                Icon(CairnIcons.Up, "Confier à l’agent principal")
            }
        },
    )
}
