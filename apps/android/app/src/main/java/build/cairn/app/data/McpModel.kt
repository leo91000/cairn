package build.cairn.app.data

import build.cairn.contracts.McpEnvironment
import build.cairn.contracts.McpReplacementInput
import java.text.Collator
import java.util.Locale
import kotlinx.serialization.Serializable
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

// How the MCP screens read a connection: its state, its tools and the agents that may call it.
// The web follows the same rules (mcp-tools.ts).

/** What a tool says it does, from the server's annotations. */
enum class ToolEffect(val label: String) {
    READ("Lecture seule"),
    WRITE("Écrit"),
    DESTRUCTIVE("Destructif"),
}

/** The tool's effect, or null when its annotations say nothing about it. */
fun toolEffect(tool: McpTool): ToolEffect? {
    val hints = tool.annotations
    if (hints == null || (hints.readOnlyHint == null && hints.destructiveHint == null)) return null
    if (hints.readOnlyHint == true) return ToolEffect.READ
    // MCP: a tool that is not read-only is destructive unless it says otherwise.
    return if (hints.destructiveHint == false) ToolEffect.WRITE else ToolEffect.DESTRUCTIVE
}

data class ToolGroup(val key: String, val label: String, val tools: List<McpTool>)

/** The most tools a connection can enable one by one; « all tools » has no limit. */
const val MAX_PICKED_TOOLS = 500

/** The label of the group that holds a whole catalogue, or the tools left out of every family. */
const val ALL_TOOLS_GROUP = "Outils"
const val OTHER_TOOLS_GROUP = "Autres"

private fun toolWords(name: String) =
    name.split(Regex("[_\\-.\\s/]+")).filter { it.isNotEmpty() }.map { it.lowercase() }

private fun groupLabel(key: String) =
    if (key.isEmpty()) OTHER_TOOLS_GROUP else key.substring(0, 1).uppercase() + key.substring(1)

/**
 * Groups a catalogue by the word after the prefix every tool shares (`acme_blog_get` and
 * `acme_blog_delete` make « Blog »). A family needs at least two tools.
 */
fun groupTools(tools: List<McpTool>): List<ToolGroup> {
    if (tools.size < 4) return listOf(ToolGroup("", ALL_TOOLS_GROUP, tools))

    val split = tools.map { toolWords(it.name) }
    var shared = 0
    while (
        split.all { parts -> parts.size > shared + 1 && parts[shared] == split[0][shared] }
    ) shared++

    val groups = linkedMapOf<String, MutableList<McpTool>>()
    tools.forEachIndexed { index, tool ->
        val key = split[index].getOrNull(shared).orEmpty()
        groups.getOrPut(key) { mutableListOf() } += tool
    }
    val other = mutableListOf<McpTool>()
    val result = mutableListOf<ToolGroup>()
    for ((key, members) in groups) {
        if (key.isEmpty() || members.size < 2) other += members
        else result += ToolGroup(key, groupLabel(key), members)
    }

    if (result.size < 2) return listOf(ToolGroup("", ALL_TOOLS_GROUP, tools))
    val collator = Collator.getInstance(Locale.ROOT)
    result.sortWith { a, b -> collator.compare(a.label, b.label) }
    if (other.isNotEmpty()) result += ToolGroup("", OTHER_TOOLS_GROUP, other)
    return result
}

/** Whether agents may call this tool, given the connection's selection. */
fun toolEnabled(enabledTools: List<String>?, name: String) =
    enabledTools == null || name in enabledTools

fun enabledToolCount(enabledTools: List<String>?, tools: List<McpTool>) = tools.count {
    toolEnabled(enabledTools, it.name)
}

fun Mcp.enabledToolCount() = enabledToolCount(enabledTools, tools)

data class AgentAccess(
    val agent: Agent,
    /** Tools this agent may call; null for every tool the connection enables. */
    val tools: List<String>?,
    /** The main agent always reaches every connection. */
    val fixed: Boolean,
)

fun agentsWithAccess(agents: List<Agent>, connection: Mcp): List<AgentAccess> {
    if (!connection.enabled) return emptyList()
    return agents.mapNotNull { agent ->
        val fixed = agent.id == MAIN_AGENT_ID
        val granted = agent.access.mcps
        if (!fixed && granted != null && connection.id !in granted) return@mapNotNull null
        val selection = if (fixed) null else agent.access.mcpTools[connection.id]
        // Tools the server no longer lists do not count.
        val tools = selection?.filter { name ->
            toolEnabled(connection.enabledTools, name) && connection.tools.any { it.name == name }
        }
        AgentAccess(agent, tools, fixed)
    }
}

enum class McpHealth(val label: String) {
    ERROR("Erreur de connexion"),
    SIGN_IN("Connexion requise"),
    CREDENTIALS("Identifiants requis"),
    UNTESTED("Non testé"),
    CONNECTED("Connecté"),
    OFF("Désactivé"),
}

fun connectionHealth(connection: Mcp): McpHealth =
    when {
        !connection.enabled -> McpHealth.OFF
        connection.auth == "bearer" && !connection.hasToken -> McpHealth.CREDENTIALS
        connection.state == "error" -> McpHealth.ERROR
        connection.auth == "oauth" &&
            (connection.state == "needs-auth" || connection.signedIn == false) -> McpHealth.SIGN_IN
        // A rejected token, or a server that started asking for credentials: OAuth cannot fix it.
        connection.state == "needs-auth" -> McpHealth.CREDENTIALS
        connection.state == "connected" -> McpHealth.CONNECTED
        else -> McpHealth.UNTESTED
    }

/** Connections that cannot serve agents until someone acts. */
fun needsAttention(connection: Mcp) =
    connectionHealth(connection) in
        setOf(McpHealth.ERROR, McpHealth.SIGN_IN, McpHealth.CREDENTIALS, McpHealth.UNTESTED)

/** The action that repairs a connection's sign-in, besides testing it again. */
enum class McpFix(val label: String, val section: McpSection = McpSection.SignIn) {
    SIGN_IN("Se connecter"),
    REPLACE_TOKEN("Remplacer le jeton"),
    CHOOSE_SIGN_IN("Choisir la connexion"),
    OAUTH_SETTINGS("Réglages OAuth"),
    NETWORK_SETTINGS("Réglages réseau", McpSection.Network),
    SERVER_SETTINGS("Modifier l’adresse", McpSection.Server),
}

private fun issuerChanged(connection: Mcp) =
    connection.error.startsWith("The OAuth issuer changed.")

private fun slackScopesRequired(connection: Mcp) =
    connection.error == "Enter the Slack user scopes approved for your app under OAuth settings."

private fun slackClientRequired(connection: Mcp) =
    connection.error == "Enter the Client ID from your Slack app under OAuth settings."

fun isSlackMcpEndpoint(url: String) =
    url.toHttpUrlOrNull()?.toString() == "https://mcp.slack.com/mcp"

fun oauthSettingsRequired(connection: Mcp) =
    connection.auth == "oauth" &&
        (issuerChanged(connection) ||
            slackScopesRequired(connection) ||
            slackClientRequired(connection) ||
            connection.error.startsWith("The provider rejected Cairn's OAuth client metadata."))

fun oauthSignInReason(connection: Mcp, fallback: String) =
    when {
        issuerChanged(connection) ->
            "L’émetteur OAuth a changé. Vérifiez le fournisseur, puis remplacez ou retirez les identifiants avant de vous reconnecter."
        slackScopesRequired(connection) ->
            "Saisissez les scopes utilisateur approuvés pour votre app Slack dans les réglages OAuth."
        slackClientRequired(connection) ->
            "Saisissez l’identifiant du client de votre app Slack dans les réglages OAuth."
        oauthSettingsRequired(connection) ->
            "Le fournisseur a refusé le client OAuth de Cairn. Saisissez un identifiant client enregistré dans les réglages OAuth."
        else -> connection.error.ifBlank { fallback }
    }

fun connectionFix(connection: Mcp): McpFix? {
    val health = connectionHealth(connection)
    if (connection.transport == "stdio" || health == McpHealth.OFF) return null
    if (connection.error == "Private network access is disabled for this connection.")
        return McpFix.NETWORK_SETTINGS
    if (connection.error == "The endpoint redirects. Configure its final URL.")
        return McpFix.SERVER_SETTINGS
    if (oauthSettingsRequired(connection)) return McpFix.OAUTH_SETTINGS
    if (connection.error == "The MCP server refused access.") {
        if (connection.auth == "oauth")
            return if (connection.signedIn == false) McpFix.SIGN_IN else McpFix.OAUTH_SETTINGS
        if (connection.auth == "bearer") return McpFix.REPLACE_TOKEN
        if (connection.auth == "none") return McpFix.CHOOSE_SIGN_IN
    }
    if (
        connection.auth == "oauth" &&
            (connection.signedIn == false ||
                (connection.signedIn == null && connection.state != "connected"))
    )
        return McpFix.SIGN_IN
    if (health !in setOf(McpHealth.SIGN_IN, McpHealth.CREDENTIALS)) return null
    return when {
        connection.auth == "oauth" -> McpFix.SIGN_IN
        connection.auth == "bearer" -> McpFix.REPLACE_TOKEN
        health == McpHealth.CREDENTIALS -> McpFix.CHOOSE_SIGN_IN
        else -> null
    }
}

/** Why a server refuses its credentials, as the list and the page say it. */
fun credentialsReason(connection: Mcp) =
    when {
        connection.auth != "bearer" ->
            "Le serveur demande maintenant des identifiants. Choisissez comment Cairn se connecte."
        !connection.hasToken ->
            "Ajoutez un jeton d’API pour que les agents puissent appeler les outils du serveur."
        else ->
            "Le serveur a refusé le jeton enregistré. Remplacez-le pour que les agents puissent appeler ses outils."
    }

/** The OAuth account's state on the connection page; empty for other sign-ins. */
fun accountState(connection: Mcp): String =
    when {
        connection.auth != "oauth" -> ""
        connection.state == "connected" && connection.signedIn != false ->
            "Connecté. Les jetons se renouvellent seuls."
        oauthSettingsRequired(connection) -> oauthSignInReason(connection, "")
        connection.state == "needs-auth" ->
            if (connection.signedIn == true) "Le fournisseur demande de se reconnecter."
            else "Connexion requise."
        connection.signedIn == false -> "Pas encore connecté."
        connection.signedIn == null -> "Testez la connexion pour la vérifier."
        connection.state == "error" -> "Connecté, mais le dernier test a échoué."
        else -> "Connecté. Testez pour vérifier la connexion."
    }

/** Host and path, or the command line, as the list shows them. */
fun endpointLabel(connection: Mcp): String =
    if (connection.transport == "stdio")
        (listOf(connection.command) + connection.args).joinToString(" ")
    else connection.url.removePrefix("https://")

/** « Vérifié il y a 3 h », « Vérifié à l’instant ». */
fun checkedLabel(at: Long, now: Long = System.currentTimeMillis()): String {
    val stamp = relativeStamp(at, now)
    return if (stamp.startsWith("il y a") || stamp == "à l’instant") "Vérifié $stamp"
    else "Vérifié le $stamp"
}

val MCP_AUTH_LABELS = mapOf("oauth" to "OAuth", "bearer" to "Jeton d’API", "none" to "Aucune")

/** The sections of a connection page, in the order the overview lists them. */
enum class McpSection(val title: String) {
    Server("Serveur"),
    SignIn("Connexion"),
    Tools("Outils"),
    Agents("Agents"),
    Network("Réseau"),
}

/** What a draft changes on its connection; availability is the header's switch. */
enum class McpChange(val section: McpSection?) {
    Server(McpSection.Server),
    SignIn(McpSection.SignIn),
    Tools(McpSection.Tools),
    Network(McpSection.Network),
    Availability(null),
}

@Serializable
data class McpEnvRow(
    val key: String,
    val value: String = "",
    val saved: Boolean = false,
    val needsValue: Boolean = false,
)

/** A connection page's edits, saved together with the connection's revision. */
@Serializable
data class McpPageDraft(
    val name: String,
    val transport: String,
    val url: String,
    val command: String,
    val args: List<String>,
    val auth: String,
    val clientId: String,
    val scopes: String,
    val allowPrivateNetwork: Boolean,
    val enabled: Boolean,
    val enabledTools: List<String>?,
    val explicitToolPolicy: Boolean = enabledTools != null,
    val token: String = "",
    val clientSecret: String = "",
    val tokenNeedsValue: Boolean = false,
    val clientSecretNeedsValue: Boolean = false,
    val env: List<McpEnvRow> = emptyList(),
) {
    companion object {
        fun of(connection: Mcp) =
            McpPageDraft(
                name = connection.name,
                transport = connection.transport,
                url = connection.url,
                command = connection.command,
                args = connection.args,
                auth = connection.auth,
                clientId = connection.clientId,
                scopes = connection.scopes,
                allowPrivateNetwork = connection.allowPrivateNetwork,
                enabled = connection.enabled,
                enabledTools = connection.enabledTools,
                env = connection.envKeys.map { McpEnvRow(it, saved = true) },
            )
    }
}

@Serializable data class McpPageEdit(val baseline: Mcp, val draft: McpPageDraft)

fun Mcp.afterCredentialRemoval(revision: Long): Mcp =
    copy(
        revision = revision,
        state = "untested",
        checkedAt = null,
        error = "",
        signedIn = false,
        hasToken = false,
        hasClientSecret = false,
        envKeys = emptyList(),
    )

/** Keep only settings that can safely be restored together with their original revision. */
fun savedMcpPageEdit(edit: McpPageEdit): String? {
    val (baseline, draft) = edit
    if (
        endpointHoldsSecret(baseline.url, baseline.command, baseline.args) ||
            endpointHoldsSecret(draft.url, draft.command, draft.args)
    )
        return null

    val variables =
        draft.env.map { row ->
            row.copy(
                value = "",
                needsValue = row.needsValue || row.value.isNotEmpty(),
            )
        }
    return boundedMcpSavedText(
        wireJson.encodeToString(
            McpPageEdit.serializer(),
            McpPageEdit(
                baseline.copy(tools = emptyList()),
                draft.copy(
                    token = "",
                    clientSecret = "",
                    tokenNeedsValue = draft.tokenNeedsValue || draft.token.isNotEmpty(),
                    clientSecretNeedsValue =
                        draft.clientSecretNeedsValue || draft.clientSecret.isNotEmpty(),
                    env = variables,
                ),
            ),
        )
    )
}

fun restoredMcpPageEdit(saved: String): McpPageEdit =
    wireJson.decodeFromString(McpPageEdit.serializer(), saved)

/**
 * After this page removed the credentials (a new revision without environment secrets), unsaved
 * edits move onto [fresh]. Removed variables stay only if a replacement value was entered.
 */
fun McpPageDraft.rebased(fresh: Mcp): McpPageDraft =
    copy(
        env =
            env.mapNotNull { row ->
                when {
                    !row.saved || row.key in fresh.envKeys -> row
                    row.value.isNotEmpty() || row.needsValue -> row.copy(saved = false)
                    else -> null
                }
            }
    )

fun McpPageDraft.changes(saved: Mcp): List<McpChange> {
    val http = transport == "http"
    val stdio = transport == "stdio"
    val envChanged =
        stdio &&
            (env.any { !it.saved || it.value.isNotEmpty() || it.needsValue } ||
                saved.envKeys.any { key -> env.none { it.saved && it.key == key } })
    return buildList {
        if (
            name != saved.name ||
                transport != saved.transport ||
                (http && url != saved.url) ||
                (stdio && (command != saved.command || args != saved.args || envChanged))
        )
            add(McpChange.Server)
        if (
            http &&
                (auth != saved.auth ||
                    (auth == "oauth" &&
                        (clientId != saved.clientId ||
                            scopes != saved.scopes ||
                            clientSecret.isNotEmpty() ||
                            clientSecretNeedsValue)) ||
                    (auth == "bearer" && (token.isNotEmpty() || tokenNeedsValue)))
        )
            add(McpChange.SignIn)
        if (!sameTools(enabledTools, saved.enabledTools)) add(McpChange.Tools)
        if (http && allowPrivateNetwork != saved.allowPrivateNetwork) add(McpChange.Network)
        if (enabled != saved.enabled) add(McpChange.Availability)
    }
}

private val ENV_NAME = Regex("[A-Za-z_]\\w*")

/** Re-enter pending replacements after restoring a draft from saved instance state. */
fun McpPageDraft.missingValues(): List<String> =
    when {
        transport == "stdio" ->
            env.filter { it.needsValue && it.key.isNotBlank() && it.value.isEmpty() }
                .map { it.key.trim() }
        auth == "bearer" && tokenNeedsValue && token.isEmpty() -> listOf("Jeton d’API")
        auth == "oauth" && clientSecretNeedsValue && clientSecret.isEmpty() ->
            listOf("Secret client OAuth")
        else -> emptyList()
    }

/**
 * Whether the edit changes the endpoint's identity (address, sign-in, client or scopes), for which
 * the server drops the saved credentials (`same_endpoint`).
 */
fun McpPageDraft.endpointChanged(saved: Mcp): Boolean {
    return credentialEndpoint() !=
        credentialEndpoint(saved.transport, saved.url, saved.auth, saved.clientId, saved.scopes)
}

private data class HttpCredentialEndpoint(
    val url: String,
    val auth: String,
    val clientId: String?,
    val scopes: String?,
)

private fun credentialEndpoint(
    transport: String,
    url: String,
    auth: String,
    clientId: String,
    scopes: String,
): HttpCredentialEndpoint? =
    if (transport != "http") null
    else
        HttpCredentialEndpoint(
            url.trim(),
            auth,
            clientId.trim().takeIf { auth == "oauth" },
            scopeWords(scopes).takeIf { auth == "oauth" },
        )

private fun McpPageDraft.credentialEndpoint() =
    credentialEndpoint(transport, url, auth, clientId, scopes)

/** Typed replacements belong to the remote endpoint where they were entered. */
fun McpPageDraft.clearCredentialsForChangedEndpoint(previous: McpPageDraft): McpPageDraft {
    val unchangedAddress =
        transport == previous.transport &&
            (transport != "http" || url.trim() == previous.url.trim())
    val next = if (unchangedAddress) this else copy(allowPrivateNetwork = false)
    return if (credentialEndpoint() == previous.credentialEndpoint()) next
    else
        next.copy(
            token = "",
            clientSecret = "",
            tokenNeedsValue = false,
            clientSecretNeedsValue = false,
        )
}

private val SCOPE_WHITESPACE =
    Regex(
        "[\\u0009-\\u000D\\u0020\\u0085\\u00A0\\u1680\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000]+"
    )

/** Scopes as the manager stores them, separated by Unicode whitespace. */
fun scopeWords(scopes: String) =
    scopes.split(SCOPE_WHITESPACE).filter { it.isNotEmpty() }.joinToString(" ")

/** What an endpoint change removes: per connection type, then for the sign-in the draft uses. */
fun McpPageDraft.endpointNotice(saved: Mcp): String =
    when {
        transport != saved.transport ->
            if (transport == "http")
                "Passer à une URL distante retire les variables d’environnement enregistrées."
            else "Passer à une commande retire le jeton ou la connexion enregistrés."
        else -> credentialsNotice()
    }

private fun McpPageDraft.credentialsNotice(): String =
    when (auth) {
        "bearer" ->
            "Cette modification retire le jeton enregistré : saisissez-le à nouveau avant d’enregistrer."
        "oauth" ->
            "Cette modification retire la connexion et le secret client enregistrés : reconnectez-vous après l’enregistrement."
        else -> "Cette modification retire les identifiants enregistrés."
    }

/** The replacement sent with the connection's revision; refuses names agents could not read. */
fun McpPageDraft.payload(saved: Mcp): McpReplacementInput {
    require((enabledTools?.size ?: 0) <= MAX_PICKED_TOOLS) {
        "Choisissez au plus $MAX_PICKED_TOOLS outils, ou « Tous les outils, y compris les nouveaux »."
    }
    val http = transport == "http"
    val stdio = transport == "stdio"
    val authKind = if (http) auth else "none"
    // Older forms kept inactive settings. Keep their saved values in the same mode so the
    // server's credential identity stays intact.
    val sameMode = transport == saved.transport && authKind == saved.auth
    val endpointUrl = url.trim()
    val rows = if (stdio) env.filter { it.key.isNotBlank() } else emptyList()
    val missing = missingValues()
    require(missing.isEmpty()) { "Renseignez la valeur de ${missing.joinToString(", ")}." }
    if (stdio) {
        require(rows.map { it.key.trim() }.toSet().size == rows.size) {
            "Les noms des variables doivent être uniques."
        }
        require(rows.all { ENV_NAME.matches(it.key.trim()) }) {
            "Un nom de variable contient des caractères invalides."
        }
    }
    val values =
        if (stdio)
            rows
                .filter { !it.saved || it.value.isNotEmpty() }
                .associate { it.key.trim() to it.value }
        else emptyMap()
    return McpReplacementInput(
        name = name.trim(),
        transport = transport,
        url =
            when {
                http && (!sameMode || endpointUrl != saved.url.trim()) -> endpointUrl
                sameMode -> saved.url
                else -> ""
            },
        command = if (stdio) command.trim() else "",
        args = if (stdio) args else emptyList(),
        auth = authKind,
        clientId =
            if (authKind == "oauth") clientId.trim() else if (sameMode) saved.clientId else "",
        scopes =
            if (authKind == "oauth") scopeWords(scopes) else if (sameMode) saved.scopes else "",
        allowPrivateNetwork = http && allowPrivateNetwork,
        enabled = enabled,
        enabledTools = enabledTools,
        // A saved key removed and typed again is replaced, not removed after being set.
        removeEnv =
            if (stdio) saved.envKeys.filter { key -> rows.none { it.key.trim() == key } }
            else emptyList(),
        env = values.takeIf { it.isNotEmpty() }?.let(::McpEnvironment),
        token = if (http && auth == "bearer") token.ifEmpty { null } else null,
        clientSecret = if (http && auth == "oauth") clientSecret.ifEmpty { null } else null,
    )
}

/** « Tous les outils, y compris les nouveaux » or an explicit list starting from every tool. */
fun McpPageDraft.withPolicy(all: Boolean, tools: List<McpTool>) =
    copy(
        explicitToolPolicy = !all,
        enabledTools =
            when {
                all -> null
                // A large catalogue starts from nothing: a connection picks at most
                // MAX_PICKED_TOOLS.
                tools.size <= MAX_PICKED_TOOLS -> tools.map { it.name }
                else -> emptyList()
            },
    )

/** Turns [names] on or off; an open policy becomes the explicit list of what stays on. */
fun McpPageDraft.withTools(names: List<String>, on: Boolean, tools: List<McpTool>): McpPageDraft {
    if (enabledTools == null && tools.size > MAX_PICKED_TOOLS) return this
    val catalogue = tools.map { it.name }
    val current = enabledTools ?: catalogue
    val picked = (if (on) current + names else current.filter { it !in names }).toSet()
    if (!explicitToolPolicy && picked == catalogue.toSet()) return copy(enabledTools = null)
    // Catalogue order first, so turning a tool off and on again is no change.
    return copy(
        enabledTools = catalogue.filter { it in picked } + picked.filter { it !in catalogue }
    )
}

/** Selections compare as sets: « all tools » (null) differs from any list. */
fun sameTools(a: List<String>?, b: List<String>?): Boolean {
    if (a == null || b == null) return a == b
    return a.toSet() == b.toSet()
}
