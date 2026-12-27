package build.cairn.app.ui

import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import kotlinx.serialization.json.*

internal enum class FlowKind {
    Condition,
    Each,
    Agent,
    Tool,
    Conversation,
    Value,
    Wait,
    Code,
}

/** One card of « Ce qui se passe »: a step told to someone who will not read the code. */
internal data class FlowStep(
    val key: String,
    val kind: FlowKind,
    val label: String,
    val title: String,
    val detail: String? = null,
    val agentId: String? = null,
    /** How deep it sits below the conditions and repetitions that lead to it. */
    val depth: Int = 0,
    /** « Alors » or « Sinon » below a condition; « Ensuite » once its steps are over. */
    val branch: String? = null,
)

private val operators =
    mapOf(
        "equals" to "est",
        "notEquals" to "n’est pas",
        "contains" to "contient",
        "startsWith" to "commence par",
        "endsWith" to "finit par",
        "matches" to "correspond à",
        "in" to "est parmi",
        "present" to "est présent",
        "absent" to "est absent",
        "greaterThan" to "est supérieur à",
        "lessThan" to "est inférieur à",
    )

/** A formula joined to other words keeps its own order of operations. */
private fun grouped(expression: String) =
    if (expression.any { it in "|&?" }) "($expression)" else expression

private fun words(value: JsonElement?): String =
    when (value.text("type")) {
        "formula" -> grouped(value.text("expression"))
        "template" -> "« ${value.text("text")} »"
        else ->
            when (val literal = (value as? JsonObject)?.get("value")) {
                is JsonPrimitive ->
                    if (literal.isString) "« ${literal.content} »" else literal.toString()
                else -> (literal ?: JsonNull).toString()
            }
    }

internal fun conditionWords(condition: JsonElement?, nested: Boolean = false): String {
    val author = words(condition.obj("author"))
    val key = words(condition.obj("key"))
    return when (val type = condition.text("type")) {
        "all",
        "any" -> {
            val conditions = condition.list("conditions")
            val several = conditions.size > 1
            val joined =
                conditions.joinToString(if (type == "all") " et " else " ou ") {
                    conditionWords(it, nested || several)
                }
            if (nested && several) "($joined)" else joined
        }
        "not" -> {
            val inner = condition.obj("condition")
            if (inner.text("type") == "ruleConversationWorking")
                "aucune conversation de la règle ne travaille encore"
            else "pas (${conditionWords(inner)})"
        }
        "compare" -> {
            val operator = condition.text("operator")
            listOfNotNull(
                    words(condition.obj("left")),
                    operators[operator] ?: operator,
                    condition
                        .obj("right")
                        ?.takeUnless { operator == "present" || operator == "absent" }
                        ?.let(::words),
                )
                .joinToString(" ")
        }
        "formula" -> condition.text("expression").let { if (nested) grouped(it) else it }
        "authorIn" -> {
            val people = condition.list("people").size
            "$author est " +
                if (people == 1) "la personne choisie" else "l’une des $people personnes choisies"
        }
        "authorStartedConversation" -> "$author a lancé la conversation $key"
        "conversationExists" -> "une conversation existe pour $key"
        "authorQuota" ->
            "$author l’a déclenchée moins de ${condition.text("limit")} fois en ${condition.text("windowMinutes")} minutes"
        "ruleConversationWorking" -> "une conversation de la règle travaille encore"
        else -> type
    }
}

private fun sentence(text: String) = text.replaceFirstChar { it.uppercase() }

/** A capital, unless it starts with a name of the rule: that one stays as it is written. */
private fun conditionTitle(condition: JsonElement?): String {
    var first = condition
    while (first.text("type") in setOf("all", "any")) first =
        first.list("conditions").firstOrNull() ?: break
    val own = first.text("type") in setOf("not", "conversationExists", "ruleConversationWorking")
    return conditionWords(condition).let { if (own) sentence(it) else it }
}

internal fun waitWords(seconds: Double): String {
    val whole = seconds.toLong()
    val (size, unit) =
        when {
            seconds % 1.0 != 0.0 || whole % 60 != 0L -> 1L to "seconde"
            whole % 86_400 == 0L -> 86_400L to "jour"
            whole % 3_600 == 0L -> 3_600L to "heure"
            else -> 60L to "minute"
        }
    val count = seconds / size
    val shown = if (count % 1.0 == 0.0) count.toLong().toString() else count.toString()
    return "$shown $unit${if (count < 2) "" else "s"}"
}

internal class FlowNames(val agent: (String) -> String, val catalog: HookRuleCatalog?) {
    fun tool(call: JsonElement?): String =
        catalog
            ?.tools
            ?.firstOrNull {
                it.instanceId == call.text("instanceId") && it.tool == call.text("tool")
            }
            ?.instanceName ?: "Plugin"
}

internal fun toolTitle(call: JsonElement?) =
    sentence(call.text("tool").replace(Regex("[_-]+"), " ").trim())

private fun actionStep(key: String, action: JsonElement?, names: FlowNames): FlowStep {
    fun said(title: String, detail: String? = null) =
        FlowStep(key, FlowKind.Conversation, "Dans la conversation", title, detail)
    return when (action.text("type")) {
        "startAgent" -> {
            val agent = action.text("agentId")
            FlowStep(
                key,
                FlowKind.Agent,
                "Avec ${names.agent(agent)}",
                buildString {
                    append("Démarrer une conversation")
                    if (action.text("ifBound") == "steer")
                        append(", ou continuer celle de la même clé")
                    if ((action as? JsonObject)?.get("unlessRuleWorking").flag() == true)
                        append(", sauf si une de la règle travaille encore")
                },
                words(action.obj("prompt")),
                agent,
            )
        }
        "callTool" -> FlowStep(key, FlowKind.Tool, names.tool(action), toolTitle(action))
        "steerConversation" -> said("Envoyer un message", words(action.obj("message")))
        "cancelConversation" -> said("Arrêter son travail")
        "answerQuestion" -> said("Répondre à sa question", words(action.obj("answer")))
        "storeValue" ->
            FlowStep(
                key,
                FlowKind.Value,
                "Retenir",
                action.text("name"),
                words(action.obj("value")),
            )
        "wait" -> {
            val seconds = action.obj("seconds")
            val fixed = seconds?.get("value").number().takeIf { seconds.text("type") == "literal" }
            FlowStep(key, FlowKind.Wait, "Attendre", fixed?.let(::waitWords) ?: words(seconds))
        }
        else -> FlowStep(key, FlowKind.Code, "Action", action.text("type"))
    }
}

private fun treeSteps(
    nodes: List<JsonElement>,
    names: FlowNames,
    depth: Int,
    branch: String? = null,
): List<FlowStep> = nodes.flatMapIndexed { index, node ->
    val start =
        when {
            index == 0 -> branch
            nodes[index - 1].text("type") == "action" -> null
            else -> "Ensuite"
        }
    val id = node.text("id")
    when (node.text("type")) {
        "if" -> {
            val otherwise = node.list("otherwise")
            listOf(
                FlowStep(
                    id,
                    FlowKind.Condition,
                    "Seulement si",
                    conditionTitle(node.obj("condition")),
                    "Sinon, rien ne se passe ici".takeIf { otherwise.isEmpty() },
                    depth = depth,
                    branch = start,
                )
            ) +
                treeSteps(node.list("then"), names, depth + 1, "Alors") +
                treeSteps(otherwise, names, depth + 1, "Sinon")
        }
        "forEach" ->
            listOf(
                FlowStep(
                    id,
                    FlowKind.Each,
                    "Pour chaque",
                    "${node.text("itemName")} de ${words(node.obj("items"))}",
                    depth = depth,
                    branch = start,
                )
            ) + treeSteps(node.list("body"), names, depth + 1)
        else -> {
            val step = actionStep(id, node.obj("action"), names).copy(depth = depth, branch = start)
            val label = node.text("label")
            listOf(
                if (label.isBlank()) step
                else
                    step.copy(
                        title = label,
                        detail = listOfNotNull(step.title, step.detail).joinToString(" · "),
                    )
            )
        }
    }
}

private val helpers =
    listOf(
        "startAgent",
        "callTool",
        "steerConversation",
        "answerQuestion",
        "cancelConversation",
        "storeValue",
        "wait",
    )
private val blockComment = Regex("""^\s*/\*[\s\S]*?\*/""", RegexOption.MULTILINE)
private val lineComment = Regex("""^\s*//.*$""", RegexOption.MULTILINE)
private val directCall = Regex("""\bcairn\s*(?:\?\.|\.)\s*(\w+)""")
private val computedCall = Regex("""\bcairn\s*(?:\?\.\s*)?\[""")

/**
 * The helpers this JavaScript may call. In doubt it names too many: a missing one would hide what
 * the rule can do.
 */
private fun namedCalls(code: String): Set<String> {
    // Only whole lines of comment go: "//" also appears inside addresses.
    val source = code.replace(blockComment, "").replace(lineComment, "")
    val direct = directCall.findAll(source).map { it.groupValues[1] }.toList()
    if (direct.size == Regex("""\bcairn\b""").findAll(source).count()) return direct.toSet()
    // The helpers also travel under another name: any word that names one counts.
    if (computedCall.containsMatchIn(source)) return helpers.toSet()
    return helpers.filter { Regex("""\b$it\b""").containsMatchIn(source) }.toSet()
}

/** What JavaScript may do, read from the calls it names. Its own conditions stay in the code. */
private fun handlerSteps(definition: JsonObject, names: FlowNames): List<FlowStep> {
    val handler = definition.obj("handler")
    val named = namedCalls(definition.text("code"))
    val also =
        listOf(
                "steerConversation" to "envoyer un message à une conversation",
                "answerQuestion" to "répondre à une question",
                "cancelConversation" to "arrêter une conversation",
                "storeValue" to "retenir une valeur",
                "wait" to "attendre",
            )
            .filter { it.first in named }
            .map { it.second }
    val listed =
        if (also.size > 1) "${also.dropLast(1).joinToString(", ")} ou ${also.last()}"
        else also.firstOrNull()
    val agent = handler.text("startAgentId").ifBlank { definition.text("executionAgentId") }
    return buildList {
        add(
            FlowStep(
                "code",
                FlowKind.Code,
                "Puis",
                "Son JavaScript décide",
                listed?.let { "Il peut aussi $it" } ?: "Ses conditions se lisent dans le code",
            )
        )
        if ("startAgent" in named)
            add(
                FlowStep(
                    "agent",
                    FlowKind.Agent,
                    "${names.agent(agent)} peut",
                    "Démarrer une conversation",
                    agentId = agent,
                )
            )
        if ("callTool" in named)
            handler.list("tools").forEachIndexed { index, tool ->
                add(
                    FlowStep(
                        "tool-$index",
                        FlowKind.Tool,
                        "${names.tool(tool)} peut",
                        toolTitle(tool),
                    )
                )
            }
    }
}

internal fun flowSteps(definition: JsonObject, names: FlowNames): List<FlowStep> =
    if (definition.obj("handler") != null) handlerSteps(definition, names)
    else treeSteps(definition.list("steps"), names, 0)
