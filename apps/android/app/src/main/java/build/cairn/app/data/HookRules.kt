package build.cairn.app.data

import build.cairn.contracts.HookRuleCatalog
import java.time.DateTimeException
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject

val cairnHookTitles =
    mapOf(
        "replyReady" to "Réponse prête",
        "questionAsked" to "Question posée",
        "progress" to "Progression",
        "ended" to "Tour terminé",
    )

val ruleBlockTitles =
    mapOf(
        "disabled" to "Désactivée",
        "emergencyPaused" to "En pause d’urgence",
        "budgetExhausted" to "Limite horaire atteinte",
        "rightsLost" to "Droits perdus",
        "membershipEnded" to "Créateur parti",
    )

val ruleBlockLifters =
    mapOf(
        "disabled" to "Son créateur peut la réactiver.",
        "emergencyPaused" to "Seul le propriétaire peut la relancer.",
        "budgetExhausted" to "Son créateur ou le propriétaire peut la relancer.",
        "rightsLost" to
            "Elle reprend d’elle-même quand le droit revient, ou quand son créateur la modifie.",
        "membershipEnded" to "Elle ne reprend jamais : dupliquez-la pour l’utiliser.",
    )

val triggeringStatusTitles =
    mapOf(
        "running" to "En cours",
        "waiting" to "En attente",
        "retrying" to "Nouvel essai",
        "completed" to "Terminé",
        "failed" to "Échec",
        "stopped" to "Arrêté",
    )

internal fun JsonElement?.text(key: String): String =
    ((this as? JsonObject)?.get(key) as? JsonPrimitive)?.contentOrNull.orEmpty()

internal fun JsonElement?.obj(key: String): JsonObject? =
    (this as? JsonObject)?.get(key) as? JsonObject

internal fun JsonElement?.list(key: String): List<JsonElement> =
    ((this as? JsonObject)?.get(key) as? JsonArray).orEmpty()

fun triggerKey(trigger: JsonElement?): String =
    when (trigger.text("type")) {
        "plugin" -> "plugin:${trigger.text("instanceId")}:${trigger.text("hook")}"
        "clock" -> "clock"
        else -> "cairn:${trigger.text("hook")}"
    }

internal fun clockDisplayZone(timezone: String): ZoneId =
    try {
        ZoneId.of(timezone)
    } catch (_: DateTimeException) {
        ZoneId.of("UTC")
    }

internal fun clockTimeFormatter(timezone: String): (Long) -> String {
    val zone = clockDisplayZone(timezone)
    val format = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM).withZone(zone)
    return { timestamp ->
        val date = format.format(Instant.ofEpochMilli(timestamp))
        if (zone.id == timezone) date else "$date UTC"
    }
}

/** Where the event comes from and what it is, for a trigger. */
fun describeTrigger(trigger: JsonElement?, catalog: HookRuleCatalog?): Pair<String, String> {
    if (trigger.text("type") == "clock") {
        val timezone = trigger.text("timezone")
        val timing =
            trigger.text("cron").ifBlank {
                trigger.text("at").toLongOrNull()?.let(clockTimeFormatter(timezone)).orEmpty()
            }
        return "Cairn" to if (timing.isBlank()) "Horloge" else "Programmation · $timing ($timezone)"
    }
    if (trigger.text("type") == "cairn")
        return "Cairn" to (cairnHookTitles[trigger.text("hook")] ?: trigger.text("hook"))
    val hook =
        catalog?.hooks?.firstOrNull {
            triggerKey(wireJson.encodeToJsonElement(it.trigger)) == triggerKey(trigger)
        }
    return (hook?.instanceName ?: "Plugin") to (hook?.title ?: trigger.text("hook"))
}

/** A JSON literal's number, for amounts such as a wait. */
fun JsonElement?.number(): Double? = (this as? JsonPrimitive)?.doubleOrNull

fun JsonElement?.flag(): Boolean? = (this as? JsonPrimitive)?.booleanOrNull

fun relativeStamp(at: Long, now: Long = System.currentTimeMillis()): String {
    val seconds = (now - at) / 1000
    return when {
        seconds < 45 -> "à l’instant"
        seconds < 3_600 -> "il y a ${seconds / 60} min"
        seconds < 86_400 -> "il y a ${seconds / 3_600} h"
        else ->
            java.text.DateFormat.getDateInstance(
                    java.text.DateFormat.MEDIUM,
                    java.util.Locale.FRENCH,
                )
                .format(java.util.Date(at))
    }
}

internal fun JsonObject?.orEmpty(): JsonObject = this ?: JsonObject(emptyMap())

internal fun JsonElement.asObject(): JsonObject = jsonObject

internal fun JsonElement.asArray(): JsonArray = jsonArray

private fun presentRuleFields(value: JsonObject): JsonObject =
    JsonObject(value.filterValues { it != JsonNull })

private fun canonicalRuleCondition(value: JsonElement): JsonElement {
    val objectValue = value as? JsonObject ?: return value
    val fields = presentRuleFields(objectValue).toMutableMap()
    when (value.text("type")) {
        "all",
        "any" ->
            fields["conditions"] = JsonArray(value.list("conditions").map(::canonicalRuleCondition))
        "not" -> value.obj("condition")?.let { fields["condition"] = canonicalRuleCondition(it) }
    }
    return JsonObject(fields)
}

private fun canonicalRuleNode(value: JsonElement): JsonElement {
    val objectValue = value as? JsonObject ?: return value
    val fields = presentRuleFields(objectValue).toMutableMap()
    if ((fields["label"] as? JsonPrimitive)?.contentOrNull == "") fields.remove("label")
    when (value.text("type")) {
        "if" -> {
            value.obj("condition")?.let { fields["condition"] = canonicalRuleCondition(it) }
            fields["then"] = JsonArray(value.list("then").map(::canonicalRuleNode))
            fields["otherwise"] = JsonArray(value.list("otherwise").map(::canonicalRuleNode))
        }
        "forEach" -> fields["body"] = JsonArray(value.list("body").map(::canonicalRuleNode))
        "action" -> value.obj("action")?.let { fields["action"] = presentRuleFields(it) }
    }
    return JsonObject(fields)
}

fun sameRuleDefinition(left: JsonObject, right: JsonObject): Boolean {
    fun canonical(value: JsonObject) =
        JsonObject(value + ("steps" to JsonArray(value.list("steps").map(::canonicalRuleNode))))
    return canonical(left) == canonical(right)
}
