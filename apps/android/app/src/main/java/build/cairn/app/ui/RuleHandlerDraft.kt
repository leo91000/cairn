package build.cairn.app.ui

import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.RuleCatalogHook
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*

// Keep settings and body together through validation, retries and encrypted draft recovery.
// The prefix cannot start a valid legacy JavaScript program.
private const val prefix = "@cairn-handler\n"
private val pretty = Json { prettyPrint = true }

internal fun HookRuleCatalog.initialRuleSelection(
    agent: String,
    instance: String,
): Pair<String, RuleCatalogHook?> {
    val selected = agents.firstOrNull { it.agentId == agent }?.agentId
    val requested = hooks.firstOrNull {
        instance.isNotBlank() &&
            wireJson.encodeToJsonElement(it.trigger).text("instanceId") == instance &&
            (selected == null || selected in it.agentIds)
    }
    val candidates = requested?.agentIds ?: agents.map { it.agentId }
    val id = if (agent.isBlank()) candidates.singleOrNull().orEmpty() else selected.orEmpty()
    return id to requested
}

@Serializable
internal data class RuleHandlerDraft(
    val name: String,
    val agent: String,
    val trigger: String,
    val options: String,
    val body: String,
) {
    fun encode(): String = prefix + Json.encodeToString(serializer(), this)

    fun definition(): JsonObject {
        val settings = Json.parseToJsonElement(options).jsonObject
        require(settings.obj("handler") != null) { "Précisez handler et ses outils." }
        return buildJsonObject {
            for ((key, value) in settings) put(key, value)
            put("name", name)
            put("executionAgentId", agent)
            put("trigger", Json.parseToJsonElement(trigger))
            put("steps", JsonArray(emptyList()))
            put("code", body)
        }
    }

    /** With some of its [settings] replaced, laid out to be read under « Avancé ». */
    fun with(settings: JsonObject, vararg fields: Pair<String, JsonElement?>) =
        copy(options = pretty.encodeToString(JsonObject.serializer(), settings.patch(*fields)))

    companion object {
        fun decode(source: String): RuleHandlerDraft? {
            if (!source.startsWith(prefix)) return null
            return runCatching { Json.decodeFromString(serializer(), source.removePrefix(prefix)) }
                .getOrNull()
        }

        fun from(definition: JsonObject): RuleHandlerDraft {
            val options =
                JsonObject(
                    definition.filterKeys { it in setOf("description", "limits", "handler") }
                )
            return RuleHandlerDraft(
                definition.text("name"),
                definition.text("executionAgentId"),
                definition.obj("trigger").toString(),
                pretty.encodeToString(JsonObject.serializer(), options),
                definition.text("code"),
            )
        }

        fun create(catalog: HookRuleCatalog, agent: String, instance: String): RuleHandlerDraft {
            val (id, hook) = catalog.initialRuleSelection(agent, instance)
            val trigger =
                hook?.let { wireJson.encodeToJsonElement(it.trigger).toString() }
                    ?: if (instance.isNotBlank())
                        """{"type":"plugin","instanceId":${JsonPrimitive(instance)},"hook":""}"""
                    else """{"type":"clock","cron":"0 9 * * *","timezone":"UTC"}"""
            val settings = buildJsonObject {
                put("description", "")
                put("limits", wireJson.encodeToJsonElement(catalog.limits.defaultLimits))
                putJsonObject("handler") { putJsonArray("tools") {} }
            }
            return RuleHandlerDraft(
                "Ma règle",
                id,
                trigger,
                pretty.encodeToString(JsonObject.serializer(), settings),
                """await cairn.storeValue("lastRun", now)""",
            )
        }
    }
}

internal fun editorSource(definition: JsonObject): RuleSource =
    if (definition.obj("handler") == null) ruleSource(definition)
    else RuleSource(RuleHandlerDraft.from(definition).encode())

internal val handlerMethods =
    listOf(
        "startAgent",
        "callTool",
        "storeValue",
        "ruleConversationWorking",
        "valueEquals",
        "wait",
        "steerConversation",
        "answerQuestion",
        "cancelConversation",
    )
private val methodPrefix = Regex("""\bcairn\.([A-Za-z]*)\z""")

internal fun completionPrefix(body: String, cursor: Int): String? {
    val next = body.getOrNull(cursor)
    if (next != null && (next.isLetterOrDigit() || next == '_' || next == '$')) return null
    return methodPrefix.find(body.substring(maxOf(0, cursor - 32), cursor))?.groupValues?.get(1)
}
