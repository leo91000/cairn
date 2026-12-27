package build.cairn.app.ui

import android.app.Application
import androidx.activity.OnBackPressedDispatcher
import androidx.activity.compose.LocalOnBackPressedDispatcherOwner
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.AgentPluginGrants
import build.cairn.contracts.ListPluginResourcesOutput
import build.cairn.contracts.PluginArgument
import build.cairn.contracts.PluginCommand
import build.cairn.contracts.PluginContributionGrant
import build.cairn.contracts.PluginGrantAccess
import build.cairn.contracts.PluginHook
import build.cairn.contracts.PluginInstanceGrant
import build.cairn.contracts.PluginManifest
import build.cairn.contracts.PluginResource
import build.cairn.contracts.PluginResourceField
import build.cairn.contracts.PluginResourceRef
import build.cairn.contracts.PluginResourceType
import build.cairn.contracts.PluginRunCredentials
import build.cairn.contracts.PluginTool
import build.cairn.contracts.ResolvePluginResourceOutput
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/**
 * The agent page: every permission is set on the agent, saved from one draft, reviewed when it adds
 * a power or a secret. Shared by the Robolectric suite and the device suite.
 */
abstract class AgentPageCases {
    @get:Rule val compose = createComposeRule()

    protected open fun capture(name: String) {}

    private val main =
        Agent(
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            createdAt = 0,
            id = MAIN_AGENT_ID,
            name = "Agent principal",
            revision = "m1",
            access =
                AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    projects = null,
                    skills = null,
                    mcps = null,
                    nodes = listOf(LOCAL_NODE_ID),
                ),
        )
    private val release =
        Agent(
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            createdAt = 0,
            id = "d3153f9f-724b-59c3-9614-ab78f231c4d3",
            name = "Release engineer",
            description = "Publie les versions web et Android",
            model = "gpt-5",
            revision = "r1",
            access =
                AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    mcps = null,
                    nodes = listOf(LOCAL_NODE_ID),
                    projects =
                        listOf(
                            "2450c72e-6174-56da-b0fc-b06868e8e8e5",
                            "6501040b-e89b-5102-9fa7-24510fb014c8",
                        ),
                    skills = listOf("global/review"),
                ),
        )

    private val nodes =
        """[{"id":"$LOCAL_NODE_ID","name":"local","local":true,"status":"online","accepting":true,"executionReady":true},""" +
            """{"id":"475328ca-1491-5a74-abfb-fb52c2e04160","name":"gpu-box","status":"online","accepting":true,"executionReady":true,"tags":["475328ca-1491-5a74-abfb-fb52c2e04160","linux"]},""" +
            """{"id":"17ce976c-733b-5e32-9840-7888af8907c0","name":"mac-mini","status":"offline","accepting":true,"tags":["macos"]},""" +
            """{"id":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503","name":"desk-native","status":"online","accepting":true,"executionReady":true,"capabilities":{"backend":"native"}}]"""

    private val catalog =
        PluginCatalog(
            packages =
                listOf(
                    PluginEntry(
                        id = "onepassword",
                        builtin = true,
                        manifest =
                            PluginManifest(
                                id = "onepassword",
                                name = "1Password",
                                agentAccess = PluginAgentAccess(description = "Read-only secrets"),
                                version = "1.0.0",
                                apiVersion = 2,
                                capabilities = emptyList(),
                            ),
                        status = "active",
                        active = null,
                        setup = null,
                        versions = emptyList(),
                    ),
                    // GitHub accounts are plugin instances granted like any other.
                    PluginEntry(
                        id = "github",
                        builtin = true,
                        manifest =
                            PluginManifest(
                                id = "github",
                                name = "GitHub",
                                agentAccess =
                                    PluginAgentAccess(
                                        description =
                                            "Granted agents' runs push and use the GitHub CLI as this account."
                                    ),
                                instances =
                                    PluginInstances(singular = "Account", plural = "Accounts"),
                                version = "1.0.0",
                                apiVersion = 2,
                                capabilities = emptyList(),
                            ),
                        status = "active",
                        active = null,
                        setup = null,
                        versions = emptyList(),
                    ),
                    PluginEntry(
                        id = "discord",
                        builtin = true,
                        manifest =
                            PluginManifest(
                                id = "discord",
                                name = "Discord",
                                capabilities = listOf("conversations.submit"),
                                version = "1.0.0",
                                apiVersion = 2,
                            ),
                        status = "active",
                        active = null,
                        setup = null,
                        versions = emptyList(),
                    ),
                    PluginEntry(
                        id = "grant-ui",
                        builtin = true,
                        manifest =
                            PluginManifest(
                                id = "grant-ui",
                                name = "Grant UI",
                                version = "1.0.0",
                                apiVersion = 2,
                                capabilities = listOf("hooks"),
                                agentAccess = PluginAgentAccess("Read, post and receive messages."),
                                resources =
                                    listOf(
                                        PluginResourceType("Servers", "server"),
                                        PluginResourceType("Channels", "channel", "server"),
                                        PluginResourceType("Threads", "thread", "channel"),
                                    ),
                                tools =
                                    listOf(
                                        PluginTool(
                                            "Read messages",
                                            JsonNull,
                                            "read",
                                            listOf(PluginResourceField("/channel", "channel")),
                                        )
                                    ),
                                commands =
                                    listOf(
                                        PluginCommand(
                                            name = "post",
                                            description = "Post messages",
                                            arguments =
                                                listOf(
                                                    PluginArgument(
                                                        name = "channel",
                                                        positional = true,
                                                        resourceType = "channel",
                                                    )
                                                ),
                                        )
                                    ),
                                hooks =
                                    listOf(
                                        PluginHook(
                                            "Receive messages",
                                            "message",
                                            JsonNull,
                                            listOf(PluginResourceField("/channel", "channel")),
                                        )
                                    ),
                                runCredentials = PluginRunCredentials(),
                            ),
                        status = "active",
                        active = null,
                        setup = null,
                        versions = emptyList(),
                    ),
                ),
            connections =
                listOf(
                    PluginConnection(
                        id = "11111111-1111-4111-8111-111111111111",
                        pluginId = "onepassword",
                        name = "Production",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                    PluginConnection(
                        id = "22222222-2222-4222-8222-222222222222",
                        pluginId = "onepassword",
                        name = "Staging",
                        enabled = false,
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                    ),
                    PluginConnection(
                        id = "33333333-3333-4333-8333-333333333333",
                        pluginId = "discord",
                        name = "#support",
                        agentId = "d3153f9f-724b-59c3-9614-ab78f231c4d3",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                    PluginConnection(
                        id = "44444444-4444-4444-8444-444444444444",
                        pluginId = "github",
                        name = "octo-work",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                    PluginConnection(
                        id = "55555555-5555-4555-8555-555555555555",
                        pluginId = "github",
                        name = "octo-home",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                    PluginConnection(
                        id = "66666666-6666-4666-8666-666666666666",
                        pluginId = "grant-ui",
                        name = "Support",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(state = "ready"),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                    PluginConnection(
                        id = "77777777-7777-4777-8777-777777777777",
                        pluginId = "grant-ui",
                        name = "Automation",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(state = "ready"),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                ),
            capabilities = emptyList(),
        )

    /** The server's refusal of two accounts of a package whose runs use their credentials. */
    private val oneInstance =
        "Grant one GitHub instance per agent: its runs use that instance's credentials."

    private class Fixture(
        val server: MockWebServer,
        val saved: CopyOnWriteArrayList<Pair<String, JsonObject>>,
        val agents: AtomicReference<List<Agent>>,
        val conflict: AtomicBoolean,
        val loseCreation: AtomicBoolean,
        /** The preview reports the delegation as suspended by an earlier change. */
        val alreadySuspended: AtomicBoolean = AtomicBoolean(false),
        /** The next agent update is rejected. */
        val rejectUpdate: AtomicBoolean = AtomicBoolean(false),
        /** Workspace reloads fail. */
        val failRefresh: AtomicBoolean = AtomicBoolean(false),
        /** The machine list fails to load. */
        val failNodes: AtomicBoolean = AtomicBoolean(false),
        /** The plugin catalog fails to load. */
        val failPlugins: AtomicBoolean = AtomicBoolean(false),
        /** The installation's MCP connections, as `GET /mcps` returns them. */
        val mcps: AtomicReference<String> = AtomicReference("[]"),
        /** Members allowed to use the agent, and the access changes the page sent. */
        val allowed: AtomicReference<List<String>> = AtomicReference(emptyList()),
        val accessChanges: CopyOnWriteArrayList<String> = CopyOnWriteArrayList(),
        /** The Beacon cannot list the installation's members. */
        val failMembers: AtomicBoolean = AtomicBoolean(false),
        /** An installation older than account access: it has no `/agents/{id}/accounts`. */
        /** Holds access changes until released, as a slow installation would. */
        val heldAccess: AtomicReference<java.util.concurrent.CountDownLatch?> =
            AtomicReference(null),
        val grantSaves: CopyOnWriteArrayList<JsonObject> = CopyOnWriteArrayList(),
        /** The next read of an agent's plugin grants fails. */
        val failGrantReads: AtomicBoolean = AtomicBoolean(false),
        val pluginCatalog: AtomicReference<PluginCatalog>,
        val grantState: ConcurrentHashMap<String, build.cairn.contracts.AgentPluginGrants>,
        val grantReadBarrier: AtomicReference<GrantReadBarrier?> = AtomicReference(null),
        val refreshWorkspace: AtomicReference<(() -> Unit)?> = AtomicReference(null),
        val failGrantWrites: AtomicBoolean = AtomicBoolean(false),
        val modelConnections: ConcurrentHashMap<String, Boolean>,
        val browserProfiles: ConcurrentHashMap<String, build.cairn.contracts.AgentBrowserProfile> =
            ConcurrentHashMap(),
        val browserProfileDeletes: CopyOnWriteArrayList<String> = CopyOnWriteArrayList(),
    )

    private class GrantReadBarrier {
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
    }

    private fun fixture(): Fixture {
        val saved = CopyOnWriteArrayList<Pair<String, JsonObject>>()
        val grantSaves = CopyOnWriteArrayList<JsonObject>()
        val grantState = ConcurrentHashMap<String, build.cairn.contracts.AgentPluginGrants>()
        val pluginCatalog = AtomicReference(catalog)
        val agents = AtomicReference(listOf(main, release))
        val conflict = AtomicBoolean(false)
        val loseCreation = AtomicBoolean(false)
        val alreadySuspended = AtomicBoolean(false)
        val rejectUpdate = AtomicBoolean(false)
        val failRefresh = AtomicBoolean(false)
        val failNodes = AtomicBoolean(false)
        val failPlugins = AtomicBoolean(false)
        val failGrantReads = AtomicBoolean(false)
        val failGrantWrites = AtomicBoolean(false)
        val modelConnections = ConcurrentHashMap(mapOf("antigravity" to false))
        val browserProfiles = ConcurrentHashMap<String, build.cairn.contracts.AgentBrowserProfile>()
        val browserProfileDeletes = CopyOnWriteArrayList<String>()
        val grantReadBarrier = AtomicReference<GrantReadBarrier?>(null)
        val mcps = AtomicReference("[]")
        val allowed = AtomicReference<List<String>>(emptyList())
        val accessChanges = CopyOnWriteArrayList<String>()
        val failMembers = AtomicBoolean(false)
        val heldAccess = AtomicReference<java.util.concurrent.CountDownLatch?>(null)
        val server = MockWebServer()
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val path =
                        request.path!!
                            .substringBefore('?')
                            .removePrefix("/api/installations/fixture/api")
                    val text = request.body.readUtf8()
                    val response = MockResponse().setHeader("Content-Type", "application/json")
                    // Like the installation: members allowed to use one agent, changed one by one.
                    Regex("^/agents/([^/]+)/browser-profile$").find(path)?.let { match ->
                        val (agent) = match.destructured
                        val currentAgent = agents.get().find { it.id == agent }
                        val current =
                            browserProfiles[agent]
                                ?: build.cairn.contracts.AgentBrowserProfile(
                                    agentId = agent,
                                    enabled = currentAgent?.access?.browser == true,
                                    hasProfile = false,
                                    inUse = false,
                                    sizeBytes = 0,
                                    revision = null,
                                    updatedAt = null,
                                    lastUsedAt = null,
                                )
                        if (request.method == "DELETE") {
                            if (current.inUse)
                                return response
                                    .setResponseCode(409)
                                    .setBody(
                                        """{"error":"Browser profile is currently in use by an active conversation."}"""
                                    )
                            browserProfileDeletes += agent
                            val deleted = current.hasProfile
                            browserProfiles[agent] =
                                current.copy(
                                    hasProfile = false,
                                    sizeBytes = 0,
                                    revision = null,
                                    updatedAt = null,
                                    lastUsedAt = null,
                                )
                            return response.setBody(
                                wireJson.encodeToString(
                                    build.cairn.contracts.DeleteAgentBrowserProfileOutput(
                                        agentId = agent,
                                        deleted = deleted,
                                    )
                                )
                            )
                        }
                        return response.setBody(
                            wireJson.encodeToString(
                                current.copy(enabled = currentAgent?.access?.browser == true)
                            )
                        )
                    }
                    Regex("^/agents/([^/]+)/accounts(?:/([^/]+))?$").find(path)?.let { match ->
                        val (agent, account) = match.destructured
                        if (request.method != "GET")
                            heldAccess.get()?.await(15, java.util.concurrent.TimeUnit.SECONDS)
                        when (request.method) {
                            "PUT" -> allowed.set((allowed.get() + account).distinct())
                            "DELETE" -> allowed.set(allowed.get() - account)
                        }
                        if (request.method != "GET") accessChanges += "${request.method} $path"
                        val accounts =
                            allowed.get().joinToString(",") {
                                """{"accountId":"$it","accessId":"access-$it","grantedAt":0}"""
                            }
                        return response.setBody("""{"agentId":"$agent","accounts":[$accounts]}""")
                    }
                    if (path == "/api/installations/fixture/sharing")
                        return if (failMembers.get())
                            response
                                .setResponseCode(503)
                                .setBody("""{"error":"Beacon indisponible"}""")
                        else
                            response.setBody(
                                """{"members":[{"id":"member-ada","email":"ada@example.test","accessId":"access-member-ada"},{"id":"member-bo","email":"bo@example.test","accessId":"access-member-bo"}],"invitations":[{"id":"invite-cy","email":"cy@example.test"}]}"""
                            )
                    if (path.endsWith("/plugin-grants")) {
                        if (request.method == "GET" && failGrantReads.getAndSet(false))
                            return response
                                .setResponseCode(503)
                                .setBody(
                                    nodeWireFixture(
                                        request.path,
                                        """{"error":"Plugin grant state unavailable"}""",
                                    )
                                )
                        if (request.method == "GET") {
                            grantReadBarrier.get()?.let { barrier ->
                                barrier.started.countDown()
                                if (!barrier.release.await(15, TimeUnit.SECONDS))
                                    return response
                                        .setResponseCode(503)
                                        .setBody(
                                            nodeWireFixture(
                                                request.path,
                                                """{"error":"Timed out waiting to release test grant read"}""",
                                            )
                                        )
                            }
                        }
                        val agent =
                            agents.get().first {
                                it.id ==
                                    path.removePrefix("/agents/").removeSuffix("/plugin-grants")
                            }
                        val before =
                            grantState[agent.id]
                                ?: build.cairn.contracts.AgentPluginGrants(
                                    agent.id,
                                    agent.plugins.map {
                                        build.cairn.contracts.PluginInstanceGrant(
                                            build.cairn.contracts.PluginGrantAccess.A(),
                                            it,
                                        )
                                    },
                                    agent.revision,
                                    emptyList(),
                                )
                        if (request.method == "PUT") {
                            val input =
                                wireJson.decodeFromString<
                                    build.cairn.contracts.ReplaceAgentPluginGrantsInput
                                >(
                                    text
                                )
                            grantSaves += wireJson.parseToJsonElement(text).jsonObject
                            if (failGrantWrites.getAndSet(false))
                                return response
                                    .setResponseCode(503)
                                    .setBody(
                                        nodeWireFixture(
                                            request.path,
                                            """{"error":"Grant update failed"}""",
                                        )
                                    )
                            if (input.revision != agent.revision)
                                return response
                                    .setResponseCode(409)
                                    .setBody(
                                        nodeWireFixture(
                                            request.path,
                                            """{"error":"Agent changed"}""",
                                        )
                                    )
                            val next =
                                before.copy(
                                    grants = input.grants,
                                    runCredentialInstances = input.runCredentialInstances,
                                    revision = "grants-${grantSaves.size}",
                                )
                            grantState[agent.id] = next
                            agents.set(
                                agents.get().map {
                                    if (it.id == agent.id)
                                        it.copy(
                                            revision = next.revision,
                                            plugins =
                                                next.grants
                                                    .filter {
                                                        it.access is
                                                            build.cairn.contracts.PluginGrantAccess.A
                                                    }
                                                    .map { it.instanceId },
                                        )
                                    else it
                                }
                            )
                            return response.setBody(
                                nodeWireFixture(request.path, wireJson.encodeToString(next))
                            )
                        }
                        return response.setBody(
                            nodeWireFixture(
                                request.path,
                                wireJson.encodeToString(before.copy(revision = agent.revision)),
                            )
                        )
                    }
                    if (request.method == "GET" && Regex("^/agents/[^/]+$").matches(path)) {
                        val profile =
                            agents.get().find { it.id == path.removePrefix("/agents/") }
                                ?: return response
                                    .setResponseCode(404)
                                    .setBody("""{"error":"Agent not found"}""")
                        return response.setBody(wireJson.encodeToString(profile))
                    }
                    if (request.method == "POST" && path == "/agents") {
                        val body = wireJson.parseToJsonElement(text).jsonObject
                        saved += path to body
                        // A replayed creation identity returns the agent it already created.
                        val created =
                            agents.get().find { it.id == "625c462a-fcff-5985-b84a-e212b3ac665d" }
                                ?: wireJson
                                    .decodeFromJsonElement<Agent>(
                                        JsonObject(
                                            body["settings"]!!.jsonObject +
                                                mapOf(
                                                    "id" to
                                                        JsonPrimitive(
                                                            "ecf23b20-8841-5456-a8d8-1e43edc19cb9"
                                                        ),
                                                    "revision" to JsonPrimitive("c1"),
                                                    "createdAt" to JsonPrimitive(0),
                                                )
                                        )
                                    )
                                    .copy(
                                        id = "625c462a-fcff-5985-b84a-e212b3ac665d",
                                        revision = "c1",
                                    )
                                    .also { agents.set(agents.get() + it) }
                        if (loseCreation.getAndSet(false))
                            return MockResponse()
                                .setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST)
                        return response.setBody(
                            nodeWireFixture(request.path, wireJson.encodeToString(created))
                        )
                    }
                    if (request.method == "PUT" && path.startsWith("/agents/")) {
                        val body = wireJson.parseToJsonElement(text).jsonObject
                        saved += path to body
                        // Like the server: runs use one account's credentials per package.
                        val github =
                            body["settings"]!!.jsonObject["plugins"]?.jsonArray.orEmpty().count {
                                it.jsonPrimitive.content.startsWith("gh-")
                            }
                        if (github > 1)
                            return response
                                .setResponseCode(400)
                                .setBody(
                                    nodeWireFixture(request.path, """{"error":"$oneInstance"}""")
                                )
                        if (rejectUpdate.getAndSet(false))
                            return response
                                .setResponseCode(429)
                                .setBody(
                                    nodeWireFixture(
                                        request.path,
                                        """{"error":"Trop de requêtes"}""",
                                    )
                                )
                        // Like the server: a stale revision is refused, an absent one is not
                        // checked.
                        val sent = body["revision"]?.jsonPrimitive?.content.orEmpty()
                        val stored =
                            agents.get().find { it.id == path.removePrefix("/agents/") }?.revision
                        val stale = sent.isNotEmpty() && stored != null && sent != stored
                        if (conflict.getAndSet(false) || stale)
                            return response
                                .setResponseCode(409)
                                .setBody(
                                    nodeWireFixture(
                                        request.path,
                                        """{"error":"This agent was changed elsewhere. Reload it before saving."}""",
                                    )
                                )
                        val updated =
                            wireJson
                                .decodeFromJsonElement<Agent>(
                                    JsonObject(
                                        body["settings"]!!.jsonObject +
                                            mapOf(
                                                "id" to
                                                    JsonPrimitive(path.removePrefix("/agents/")),
                                                "revision" to JsonPrimitive("saved"),
                                                "createdAt" to JsonPrimitive(0),
                                            )
                                    )
                                )
                                .copy(
                                    id = path.removePrefix("/agents/"),
                                    revision = "saved-${saved.size}",
                                )
                        agents.set(agents.get().map { if (it.id == updated.id) updated else it })
                        return response.setBody(
                            nodeWireFixture(request.path, wireJson.encodeToString(updated))
                        )
                    }
                    if (path == "/skills" && failRefresh.get())
                        return response
                            .setResponseCode(409)
                            .setBody(
                                nodeWireFixture(
                                    request.path,
                                    """{"error":"Rechargement impossible"}""",
                                )
                            )
                    if (path == "/plugins" && failPlugins.get())
                        return response
                            .setResponseCode(409)
                            .setBody(
                                nodeWireFixture(
                                    request.path,
                                    """{"error":"Plugins indisponibles"}""",
                                )
                            )
                    if (path == "/nodes" && failNodes.get())
                        return response
                            .setResponseCode(409)
                            .setBody(
                                nodeWireFixture(request.path, """{"error":"Nodes indisponibles"}""")
                            )
                    if (
                        request.method == "GET" &&
                            path ==
                                "/plugins/grant-ui/connections/66666666-6666-4666-8666-666666666666/resources"
                    ) {
                        val resourceType = request.requestUrl?.queryParameter("resourceType")
                        val page = request.requestUrl?.queryParameter("page")?.toIntOrNull() ?: 1
                        val query = request.requestUrl?.queryParameter("query").orEmpty()
                        val all =
                            when (resourceType) {
                                "server" ->
                                    listOf(PluginResource("guild", "Team", resourceType = "server"))
                                "channel" ->
                                    listOf(
                                        PluginResource(
                                            "support",
                                            "#support",
                                            PluginResourceRef("guild", "server"),
                                            "channel",
                                        ),
                                        PluginResource(
                                            "general",
                                            "#general",
                                            PluginResourceRef("guild", "server"),
                                            "channel",
                                        ),
                                    )
                                else -> emptyList()
                            }
                        val resources =
                            if (resourceType == "channel" && query.isBlank())
                                all.filterIndexed { index, _ -> index == page - 1 }
                            else all.filter { it.name.contains(query, ignoreCase = true) }
                        val output =
                            ListPluginResourcesOutput(
                                resources,
                                if (resourceType == "channel" && query.isBlank() && page == 1) 2
                                else null,
                            )
                        return response.setBody(
                            nodeWireFixture(request.path, wireJson.encodeToString(output))
                        )
                    }
                    if (
                        request.method == "GET" &&
                            path ==
                                "/plugins/grant-ui/connections/66666666-6666-4666-8666-666666666666/resources/ancestors"
                    ) {
                        val resourceType = request.requestUrl?.queryParameter("resourceType")
                        val id = request.requestUrl?.queryParameter("id").orEmpty()
                        val resource =
                            when (resourceType) {
                                "server" -> PluginResource(id, "Team", resourceType = "server")
                                else ->
                                    PluginResource(
                                        id,
                                        if (id == "support") "#support" else "#general",
                                        PluginResourceRef("guild", "server"),
                                        "channel",
                                    )
                            }
                        val ancestors =
                            if (resourceType == "server") emptyList()
                            else listOf(PluginResource("guild", "Team", resourceType = "server"))
                        val output = ResolvePluginResourceOutput(ancestors, resource)
                        return response.setBody(
                            nodeWireFixture(request.path, wireJson.encodeToString(output))
                        )
                    }
                    val body =
                        when {
                            path.endsWith("/preview") ->
                                if (path.startsWith("/agents/d3153f9f-724b-59c3-9614-ab78f231c4d3"))
                                    """{"runs":{"queued":0,"running":0},"delegations":[{"id":"33333333-3333-4333-8333-333333333333","pluginId":"discord","name":"#support","enabled":true,"suspended":true,"blocked":null,"alreadySuspended":${alreadySuspended.get()}}],"accounts":[{"email":"owner@example.test"},{"email":"member@example.test"}]}"""
                                else
                                    """{"runs":{"queued":0,"running":0},"delegations":[],"accounts":[{"email":"owner@example.test"},{"email":"member@example.test"}]}"""
                            path == "/agents" ->
                                wireJson.encodeToString(
                                    build.cairn.contracts.ListAgentsOutput(agents.get())
                                )
                            path == "/projects" ->
                                """{"projects":[{"id":"2450c72e-6174-56da-b0fc-b06868e8e8e5","name":"cairn","path":"/srv/cairn","description":"","baseBranch":"main","sourceMode":"remote","origin":"","source":null,"revision":"fixture-revision","createdAt":0},{"id":"6501040b-e89b-5102-9fa7-24510fb014c8","name":"SheetOM","path":"/srv/sheetom","description":"","baseBranch":"main","sourceMode":"remote","origin":"","source":null,"revision":"fixture-revision","createdAt":0}]}"""
                            path == "/mcps" -> """{"mcps":${mcps.get()}}"""
                            path == "/skills" ->
                                """[{"name":"review","scope":"global"},{"name":"lint","scope":"2450c72e-6174-56da-b0fc-b06868e8e8e5"}]"""
                            path == "/nodes" -> nodes
                            path == "/plugins" -> wireJson.encodeToString(pluginCatalog.get())
                            path == "/api/installations" -> beaconInstallationsFixture()
                            path == "/api/account/session" -> beaconAccountFixture("fixture")
                            path.endsWith("/models") || path.endsWith("/model-availability") -> {
                                val provider = path.substringBeforeLast('/').substringAfterLast('/')
                                val connected = modelConnections[provider] ?: true
                                """{"models":[],"connected":$connected}"""
                            }
                            path.endsWith("/overview") -> installationOverviewFixture()
                            else ->
                                if (
                                    request.requestUrl?.encodedPath?.endsWith("/api/projects") ==
                                        true
                                )
                                    """{"projects":[]}"""
                                else if (
                                    request.requestUrl?.encodedPath?.endsWith("/api/agents") == true
                                )
                                    """{"agents":[]}"""
                                else if (
                                    request.requestUrl?.encodedPath?.endsWith("/api/mcps") == true
                                )
                                    """{"mcps":[]}"""
                                else "[]"
                        }
                    return response.setBody(nodeWireFixture(request.path, body))
                }
            }
        server.start()
        return Fixture(
            server,
            saved,
            agents,
            conflict,
            loseCreation,
            alreadySuspended,
            rejectUpdate,
            failRefresh,
            failNodes,
            failPlugins,
            mcps,
            allowed,
            accessChanges,
            failMembers,
            heldAccess,
            grantSaves,
            failGrantReads,
            pluginCatalog,
            grantState,
            grantReadBarrier,
            AtomicReference(null),
            failGrantWrites,
            modelConnections,
            browserProfiles,
            browserProfileDeletes,
        )
    }

    private var backDispatcher: OnBackPressedDispatcher? = null
    private val left = AtomicBoolean(false)

    /** The agent whose page follows its creation. */
    private val created = AtomicReference<String>()

    /**
     * Shows the agent page against a fresh fixture, runs [body], then unmounts the page and clears
     * its view model before the server closes, so no work leaks into the next journey.
     */
    private fun journey(
        agentId: String,
        prepare: (Fixture) -> Unit = {},
        navigate: (String) -> Unit = {},
        body: (Fixture) -> Unit,
    ) {
        val fixture = fixture().also(prepare)
        fixture.server.use {
            FixtureUi(compose).use { ui ->
                val vm =
                    CairnViewModel(
                        ApplicationProvider.getApplicationContext<Application>(),
                        object : SessionVault {
                            override fun read(origin: String): String? = null

                            override fun write(origin: String, cookie: String?) {}
                        },
                        beaconOrigin = "",
                    )
                fixture.refreshWorkspace.set { vm.perform { refresh() } }
                ui.setContent(vm) {
                    val state by vm.state.collectAsStateWithLifecycle()
                    backDispatcher =
                        LocalOnBackPressedDispatcherOwner.current?.onBackPressedDispatcher
                    var loaded by remember { mutableStateOf(false) }
                    if (state.agents.isNotEmpty()) loaded = true
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready }
                        vm.connect(fixture.server.url("/").toString())
                    }
                    CairnTheme {
                        Surface(Modifier.fillMaxSize()) {
                            Box(Modifier.systemBarsPadding()) {
                                if (loaded)
                                    AgentScreen(
                                        vm,
                                        state,
                                        agentId,
                                        back = { left.set(true) },
                                        chat = {},
                                        navigate = navigate,
                                        created = {
                                            created.set(it)
                                            left.set(true)
                                        },
                                    )
                            }
                        }
                    }
                }
                compose.waitUntil(30000) {
                    compose.onAllNodesWithTag("agent-overview").fetchSemanticsNodes().isNotEmpty()
                }
                tab("Accès")
                body(fixture)
            }
        }
    }

    private fun tab(label: String) = compose.openAgentTab(label)

    private fun open(section: AgentSection) {
        tab(section.tab.label)
        compose.onNodeWithTag("agent-section-${section.name}").performScrollTo().performClick()
        compose.waitForIdle()
    }

    @Test
    fun returningToADisconnectedEngineRestoresItsSavedModel() {
        val disconnected = release.copy(provider = "antigravity", model = "gemini-saved")
        val route = AtomicReference<String>()
        journey(
            release.id,
            prepare = { it.agents.set(listOf(main, disconnected)) },
            navigate = route::set,
        ) {
            open(AgentSection.Engine)
            compose.onNodeWithTag("model-picker").performScrollTo().performClick()
            val sheet = hasAnyAncestor(hasTestTag("model-settings-sheet"))
            fun choose(name: String) {
                val tile = sheet and hasText(name) and hasClickAction() and isEnabled()
                compose.waitUntil(10000) {
                    compose.onAllNodes(tile).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNode(tile).performScrollTo().performClick().assertIsSelected()
            }
            choose("Codex")
            choose("Antigravity")
            compose.onNode(sheet and hasText("gemini-saved")).assertExists()
            compose.onNodeWithText("Ouvrir les connexions").performScrollTo().performClick()
            assertEquals("connections", route.get())
        }
    }

    @Test
    fun aNewAgentCannotKeepAnUnavailableCodingAgent() {
        journey("", prepare = { it.modelConnections["codex"] = false }) { fixture ->
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Nouvel agent")
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Connectez Codex ou choisissez un autre assistant de code.")
            assertTrue(fixture.saved.isEmpty())

            open(AgentSection.Engine)
            compose.onNodeWithTag("model-picker").performScrollTo().performClick()
            val sheet = hasAnyAncestor(hasTestTag("model-settings-sheet"))
            compose.onNode(sheet and hasText("Codex") and hasClickAction()).assertDoesNotExist()
            compose
                .onNodeWithTag("unconnected-agents")
                .assertTextContains("Codex", substring = true)
        }
    }

    @Test
    fun creationReplayRecoversTheAgentBeforeCheckingADifferentCodingAgent() {
        journey(
            "",
            prepare = {
                it.loseCreation.set(true)
                it.modelConnections["antigravity"] = true
            },
        ) { fixture ->
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Nouvel agent")
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)

            open(AgentSection.Engine)
            compose.onNodeWithTag("model-picker").performScrollTo().performClick()
            val tile =
                hasAnyAncestor(hasTestTag("model-settings-sheet")) and
                    hasText("Antigravity") and
                    hasClickAction() and
                    isEnabled()
            compose.waitUntil(10000) { compose.onAllNodes(tile).fetchSemanticsNodes().isNotEmpty() }
            compose.onNode(tile).performScrollTo().performClick().assertIsSelected()
            compose.onNodeWithText("Terminé").performClick()
            back()

            fixture.modelConnections["antigravity"] = false
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Connectez Antigravity", substring = true)
            assertEquals(listOf("/agents", "/agents"), fixture.saved.map { it.first })
            val recovered = fixture.agents.get().single { it.name == "Nouvel agent" }
            assertEquals("codex", recovered.provider)
        }
    }

    private fun back() {
        compose.onNodeWithContentDescription("Retour").performClick()
        compose.waitForIdle()
    }

    /** Sections load their nodes and plugin instances when the page opens. */
    private fun waitForDescription(description: String) {
        compose.waitUntil(15000) {
            compose.onAllNodesWithContentDescription(description).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun waitForText(text: String, substring: Boolean = false) {
        compose.waitUntil(15000) {
            if (!compose.mainClock.autoAdvance) compose.mainClock.advanceTimeByFrame()
            compose
                .onAllNodesWithText(text, substring = substring)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    /** A lost response starts connection recovery, which disables saving until it ends. */
    private fun waitForEnabled(text: String) {
        compose.waitUntil(20000) {
            compose.onAllNodes(hasText(text) and isEnabled()).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun confirmReview() {
        compose.waitUntil(15000) {
            compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
        }
        compose
            .onNode(hasText("Enregistrer") and hasAnyAncestor(hasTestTag("agent-review")))
            .performClick()
    }

    @Test
    fun ownerChoosesWhoCanUseTheAgentWithSwitchesThatApplyAtOnce() {
        journey(release.id) { fixture ->
            waitForText("Vous seul")
            compose.onNodeWithTag("agent-section-People").performScrollTo()
            capture("agent-people-overview")
            open(AgentSection.People)
            val ada = "Autoriser ada@example.test à utiliser Release engineer"
            waitForDescription(ada)
            compose.onNodeWithText("L’agent agit comme un rôle").assertExists()
            compose.onNodeWithText("Vous · propriétaire").assertExists()
            compose.onNodeWithText("owner@example.test").assertExists()
            compose.onNodeWithText("🔒 Toujours").assertExists()
            // An invitation shows, without a switch until it is accepted.
            compose.onNodeWithTag("agent-invited-invite-cy").assertExists()
            compose.onNodeWithTag("agent-people-installation").assertDoesNotExist()
            compose.onNodeWithContentDescription(ada).assertIsOff().performClick()
            compose.waitUntil(15000) { fixture.accessChanges.isNotEmpty() }
            assertEquals(
                listOf("PUT /agents/${release.id}/accounts/member-ada"),
                fixture.accessChanges.toList(),
            )
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(hasContentDescription(ada) and isOn())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Peut utiliser cet agent").assertExists()
            // Access applies at once: nothing joins the unsaved profile changes.
            compose.onNodeWithText("Enregistrer").assertDoesNotExist()
            capture("agent-people")
            back()
            waitForText("Vous et 1 membre · ada@example.test")
            compose.onNodeWithText("Partagé").assertExists()

            open(AgentSection.People)
            waitForDescription(ada)
            // Leaving the section before the answer still shows the change that applied.
            val held = java.util.concurrent.CountDownLatch(1)
            fixture.heldAccess.set(held)
            compose.onNodeWithContentDescription(ada).assertIsOn().performClick()
            back()
            held.countDown()
            compose.waitUntil(15000) { fixture.accessChanges.size == 2 }
            assertEquals(
                "DELETE /agents/${release.id}/accounts/member-ada",
                fixture.accessChanges.last(),
            )
            waitForText("Vous seul")
            assertTrue(fixture.saved.isEmpty())
        }
    }

    @Test
    fun peopleWarnAboutInstallationManagersAndRecoverFromAnUnavailableBeacon() {
        journey(
            release.id,
            prepare = { fixture ->
                fixture.failMembers.set(true)
                fixture.agents.set(
                    listOf(main, release.copy(access = release.access.copy(installation = true)))
                )
            },
        ) { fixture ->
            waitForText(NOT_LOADED)
            open(AgentSection.People)
            compose.onNodeWithTag("agent-people-installation").assertExists()
            waitForText("Réessayer")
            compose.onNodeWithText("Beacon indisponible", substring = true).assertExists()
            capture("agent-people-unavailable")
            fixture.failMembers.set(false)
            compose.onNodeWithText("Réessayer").performClick()
            waitForDescription("Autoriser bo@example.test à utiliser Release engineer")
            compose.onNodeWithText("Réessayer").assertDoesNotExist()
            capture("agent-people-installation")
        }
    }

    @Test
    fun mainAgentShowsFixedAccessAndKeepsItsEditableGrants() {
        journey(MAIN_AGENT_ID) { fixture ->
            compose
                .onNodeWithText(
                    "L’agent principal a accès à tous les projets, skills et MCP, y compris futurs."
                )
                .assertExists()
            assertEquals(3, compose.onAllNodesWithText("🔒 Fixé").fetchSemanticsNodes().size)
            // GitHub has no section of its own: its accounts are plugin grants.
            compose.onNodeWithTag("agent-section-Github").assertDoesNotExist()
            // Fixed rows do not open: Android used to offer restrictions the server rejects.
            compose.onNodeWithTag("agent-section-Projects").assertHasNoClickAction()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Aucun accès").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Aucun accès").assertExists()
            capture("agent-main")

            open(AgentSection.Plugins)
            waitForDescription("Accès à Production")
            compose.onAllNodesWithText("1Password · comptes de service").assertCountEquals(2)
            compose.onNodeWithContentDescription("Accès à Production").assertIsOff().performClick()
            back()
            compose.onNodeWithText("● 1 modification non enregistrée").assertExists()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.isNotEmpty() }
            val body = fixture.grantSaves.single()
            assertEquals(MAIN_AGENT_ID, body["agentId"]!!.jsonPrimitive.content)
            assertEquals(
                "11111111-1111-4111-8111-111111111111",
                body["grants"]!!
                    .jsonArray
                    .single()
                    .jsonObject["instanceId"]!!
                    .jsonPrimitive
                    .content,
            )
            assertEquals("m1", body["revision"]!!.jsonPrimitive.content)
            assertTrue(fixture.saved.isEmpty())
            compose
                .onNodeWithContentDescription(helpLabel("Accès de l’agent principal"))
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithText("L’agent principal a toujours accès", substring = true)
                .assertExists()
        }
    }

    @Test
    fun helpKeepsWhatTheAgentPageNoLongerWritesInFull() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") {
            fun explains(about: String, text: String) {
                compose.onNodeWithText(text, substring = true).assertDoesNotExist()
                compose
                    .onNodeWithContentDescription(helpLabel(about))
                    .performScrollTo()
                    .performClick()
                waitForText(text, substring = true)
            }
            open(AgentSection.Nodes)
            waitForDescription("Exécuter ses conversations sur gpu-box")
            explains("Exécution native sur l’hôte", "Partage le GPU et les outils de l’hôte")
            explains("Exécuter ou suspendre les autres", "pour 15 minutes par demande")
            back()
            open(AgentSection.Powers)
            explains("Navigateur (Patchright)", "lire les cookies et le stockage web")
            explains("Déléguer des tâches", "une limite de 5 tâches déléguées simultanées")
        }
    }

    @Test
    fun exclusiveReservationIsGrantedOnlyWhereTheAgentRuns() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            open(AgentSection.Nodes)
            waitForDescription("Réserver gpu-box en exclusivité")
            compose
                .onNodeWithContentDescription("Réserver gpu-box en exclusivité")
                .performScrollTo()
                .assertIsNotEnabled()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur gpu-box")
                .performScrollTo()
                .assertIsOff()
                .performClick()
            compose
                .onNodeWithContentDescription("Réserver gpu-box en exclusivité")
                .performScrollTo()
                .assertIsEnabled()
                .performClick()
                .assertIsOn()
            // Every authorized node supports reservations. Removing execution also removes its
            // grant.
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur mac-mini")
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithContentDescription("Réserver mac-mini en exclusivité")
                .performScrollTo()
                .assertIsEnabled()
                .performClick()
                .assertIsOn()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur mac-mini")
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithContentDescription("Réserver mac-mini en exclusivité")
                .performScrollTo()
                .assertIsNotEnabled()
                .assertIsOff()
            compose
                .onNodeWithContentDescription("Réserver gpu-box en exclusivité")
                .performScrollTo()
            capture("agent-nodes")
            back()
            waitForText("2 sur 3 · exclusivité sur 1")
            capture("agent-overview")
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            compose
                .onNodeWithText("Ajout : réservation exclusive sur gpu-box", substring = true)
                .assertExists()
            compose.onNodeWithText("Réapprouver les nouveaux accès pour « #support »").assertIsOn()
            capture("agent-review")
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            val body = fixture.saved.single().second
            val access = body["settings"]!!.jsonObject["access"]!!.jsonObject
            assertEquals(
                listOf(LOCAL_NODE_ID, "475328ca-1491-5a74-abfb-fb52c2e04160"),
                access["nodes"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertEquals(
                JsonArray(listOf(JsonPrimitive("475328ca-1491-5a74-abfb-fb52c2e04160"))),
                body["settings"]!!.jsonObject["exclusiveNodes"],
            )
            assertFalse("exclusiveNodes" in access)
            assertEquals(
                JsonArray(listOf(JsonPrimitive("33333333-3333-4333-8333-333333333333"))),
                body["review"]!!.jsonObject["reapproveDelegations"],
            )
            assertEquals("r1", body["revision"]!!.jsonPrimitive.content)
        }
    }

    @Test
    fun nodePrioritiesAreOrderedPerAgentAndNeverGrantExecutionAccess() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            open(AgentSection.Nodes)
            waitForText("Prioriser gpu-box")
            compose.onNodeWithText("Prioriser gpu-box").performScrollTo().assertIsNotEnabled()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur gpu-box")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("Prioriser gpu-box").performScrollTo().performClick()
            compose.onNodeWithText("Prioriser Runner actuel").performScrollTo().performClick()
            compose
                .onNodeWithContentDescription("Descendre gpu-box")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("1. Runner actuel").assertExists()
            compose.onNodeWithText("2. gpu-box").assertExists()
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                fixture.saved.isNotEmpty() ||
                    compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            if (fixture.saved.isEmpty()) confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            val settings = fixture.saved.single().second["settings"]!!.jsonObject
            assertEquals(
                JsonArray(
                    listOf(
                        JsonPrimitive(LOCAL_NODE_ID),
                        JsonPrimitive("475328ca-1491-5a74-abfb-fb52c2e04160"),
                    )
                ),
                settings["nodePriorities"],
            )
            assertEquals(
                VM_BACKEND,
                settings["access"]!!.jsonObject["backend"]!!.jsonPrimitive.content,
            )
        }
    }

    @Test
    fun onePasswordAccountIsGrantedFromTheAgentWithReadableSkills() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            open(AgentSection.Skills)
            compose.onNodeWithText("review · Global").assertExists()
            compose.onNodeWithText("lint · cairn").assertExists()
            compose.onNodeWithText("global/review").assertDoesNotExist()
            back()

            open(AgentSection.Plugins)
            waitForDescription("Accès à Production")
            compose.onAllNodesWithText("1Password · comptes de service").assertCountEquals(2)
            compose
                .onAllNodesWithText(
                    "L’agent peut lire les secrets du compte, et en écrire si le compte l’autorise. Aucun accès par défaut, Main compris. Un secret déjà lu ne peut pas être rappelé."
                )
                .assertCountEquals(2)
            compose.onNodeWithText("Compte désactivé").assertExists()
            compose
                .onNodeWithText("Répond en tant que cet agent sur « #support »", substring = true)
                .performScrollTo()
                .assertExists()
            compose
                .onNodeWithContentDescription("Accès à Production")
                .performScrollTo()
                .performClick()
            compose.onNodeWithContentDescription("Accès à Production").performScrollTo()
            capture("agent-secrets")
            back()
            compose.onNodeWithText("1Password : 1 compte").assertExists()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("1Password · Production").assertExists()
            compose.onNodeWithText("Aucun accès → Accès complet").assertExists()
            compose.onNodeWithTag("agent-review-audience").assertExists()
            // Declining the reapproval is possible: the bot then stops until it is reapproved.
            compose
                .onNodeWithText("Réapprouver les nouveaux accès pour « #support »")
                .performClick()
            compose
                .onNodeWithText("Ce bot sera suspendu jusqu’à sa reconfirmation sur l’instance.")
                .assertExists()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.isNotEmpty() }
            assertEquals(
                "11111111-1111-4111-8111-111111111111",
                fixture.grantSaves
                    .single()["grants"]!!
                    .jsonArray
                    .single()
                    .jsonObject["instanceId"]!!
                    .jsonPrimitive
                    .content,
            )
        }
    }

    @Test
    fun aDelegationSuspendedEarlierIsNotReapprovedByDefault() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            fixture.alreadySuspended.set(true)
            // An earlier suspension alone does not open the review.
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Release bot")
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                fixture.saved.size == 1 &&
                    compose.onAllNodesWithTag("agent-save-bar").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithTag("agent-review").assertDoesNotExist()
            assertTrue(
                fixture.saved
                    .single()
                    .second["review"]!!
                    .jsonObject["reapproveDelegations"]!!
                    .jsonArray
                    .isEmpty()
            )

            // When a grant opens it, the delegation is listed unchecked.
            open(AgentSection.Plugins)
            waitForDescription("Accès à Production")
            compose.onNodeWithContentDescription("Accès à Production").performClick()
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            // Reapproving would also approve the earlier, unreviewed change: it stays unchecked.
            compose.onNodeWithText("Réapprouver les nouveaux accès pour « #support »").assertIsOff()
            compose
                .onNodeWithText(
                    "Déjà suspendu par une modification précédente. Ne le réapprouvez qu’après avoir vérifié ses accès actuels."
                )
                .assertExists()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.size == 1 }
            assertEquals(1, fixture.saved.size)
        }
    }

    @Test
    fun aGrantOnlyEditAppliesAnExplicitReapprovalOfAnEarlierSuspension() {
        journey(release.id) { fixture ->
            fixture.alreadySuspended.set(true)
            open(AgentSection.Plugins)
            waitForDescription("Accès à Production")
            compose.onNodeWithContentDescription("Accès à Production").performClick()
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            val reapproval =
                compose.onNodeWithText("Réapprouver les nouveaux accès pour « #support »")
            reapproval.assertIsOff().performScrollTo().performClick().assertIsOn()
            confirmReview()
            compose.waitUntil(15000) {
                fixture.grantSaves.size == 1 &&
                    compose.onAllNodesWithTag("agent-save-bar").fetchSemanticsNodes().isEmpty()
            }
            val profile = fixture.saved.single().second
            assertEquals("r1", profile["revision"]!!.jsonPrimitive.content)
            assertTrue(profile["settings"]!!.jsonObject["plugins"]!!.jsonArray.isEmpty())
            assertEquals(
                listOf("33333333-3333-4333-8333-333333333333"),
                profile["review"]!!.jsonObject["reapproveDelegations"]!!.jsonArray.map {
                    it.jsonPrimitive.content
                },
            )
            // The grant write applies at the revision returned by that accepted reapproval.
            assertEquals("saved-1", fixture.grantSaves.single()["revision"]!!.jsonPrimitive.content)
            assertEquals(
                listOf("11111111-1111-4111-8111-111111111111"),
                fixture.agents.get().single { it.id == release.id }.plugins,
            )
        }
    }

    @Test
    fun twoGithubInstancesCanBeGrantedWithoutImplicitCredentials() {
        journey(release.id) { fixture ->
            // Keep this grant-only test separate from a deliberately selected reapproval.
            fixture.alreadySuspended.set(true)
            open(AgentSection.Plugins)
            waitForDescription("Accès à octo-work")
            compose
                .onNodeWithContentDescription("Accès à octo-work")
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithContentDescription("Accès à octo-home")
                .performScrollTo()
                .performClick()
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.size == 1 }
            val body = fixture.grantSaves.single()
            assertEquals(2, body["grants"]!!.jsonArray.size)
            assertTrue(body["runCredentialInstances"]!!.jsonArray.isEmpty())
            assertTrue(fixture.saved.isEmpty())
        }
    }

    @Test
    fun profileEditIsSavedWhenGrantRevocationFails() {
        val support = "66666666-6666-4666-8666-666666666666"
        journey(
            release.id,
            prepare = { fixture ->
                fixture.agents.set(
                    fixture.agents.get().map {
                        if (it.id == release.id) it.copy(plugins = listOf(support)) else it
                    }
                )
                fixture.failGrantWrites.set(true)
            },
        ) { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : full")
            compose
                .onNodeWithContentDescription("Accès à Support : none")
                .performScrollTo()
                .performClick()
            compose.onNodeWithContentDescription("Accès à Support : none").assertIsSelected()
            back()
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Release without Support")
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) {
                fixture.saved.isNotEmpty() && fixture.grantSaves.isNotEmpty()
            }
            waitForText("Grant update failed")

            val settings = fixture.saved.single().second["settings"]!!.jsonObject
            assertEquals(
                listOf(support),
                settings["plugins"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            val savedProfile = fixture.agents.get().single { it.id == release.id }
            assertEquals("Release without Support", savedProfile.name)
            assertEquals(listOf(support), savedProfile.plugins)
            assertTrue(fixture.grantSaves.single()["grants"]!!.jsonArray.isEmpty())
            assertTrue(fixture.grantSaves.single()["runCredentialInstances"]!!.jsonArray.isEmpty())
        }
    }

    @Test
    fun profileEditDoesNotGrantFullPluginAccessWhenGrantSaveFails() {
        val support = "66666666-6666-4666-8666-666666666666"
        journey(
            release.id,
            prepare = { fixture ->
                fixture.grantState[release.id] =
                    AgentPluginGrants(
                        release.id,
                        listOf(
                            PluginInstanceGrant(
                                PluginGrantAccess.B(
                                    listOf(PluginContributionGrant("tool", "read", emptyList()))
                                ),
                                support,
                            )
                        ),
                        release.revision,
                        emptyList(),
                    )
                fixture.failGrantWrites.set(true)
            },
        ) { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : selected")
            compose
                .onNodeWithContentDescription("Accès à Support : full")
                .performScrollTo()
                .performClick()
            back()
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Release with pending Support")
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            waitForText("Grant update failed")

            val settings = fixture.saved.single().second["settings"]!!.jsonObject
            assertTrue(settings["plugins"]!!.jsonArray.isEmpty())
            val savedProfile = fixture.agents.get().single { it.id == release.id }
            assertEquals("Release with pending Support", savedProfile.name)
            assertTrue(savedProfile.plugins.isEmpty())
            assertEquals(
                "full",
                fixture.grantSaves
                    .single()["grants"]!!
                    .jsonArray
                    .single()
                    .jsonObject["access"]!!
                    .jsonObject["type"]!!
                    .jsonPrimitive
                    .content,
            )
            assertTrue(
                fixture.grantState[release.id]!!.grants.single().access is PluginGrantAccess.B
            )
        }
    }

    @Test
    fun retappingSelectedModePreservesContributionsResourcesAndCredentialSupplier() {
        val support = "66666666-6666-4666-8666-666666666666"
        journey(
            release.id,
            prepare = { fixture ->
                fixture.grantState[release.id] =
                    AgentPluginGrants(
                        release.id,
                        listOf(
                            PluginInstanceGrant(
                                PluginGrantAccess.B(
                                    listOf(
                                        PluginContributionGrant(
                                            "tool",
                                            "read",
                                            listOf(PluginResourceRef("support", "channel")),
                                        ),
                                        PluginContributionGrant("runCredentials", "", emptyList()),
                                    )
                                ),
                                support,
                            )
                        ),
                        release.revision,
                        listOf(support),
                    )
            },
        ) { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : selected")
            waitForText("Team › #support et descendants")
            compose
                .onNodeWithContentDescription("Accès à Support : selected")
                .assertIsSelected()
                .performScrollTo()
                .performClick()

            compose.onNodeWithContentDescription("Read messages (Outil)").assertIsOn()
            compose.onNodeWithContentDescription("Identifiants de run (Identifiants)").assertIsOn()
            compose.onNodeWithText("Team › #support et descendants").assertExists()
            compose
                .onAllNodesWithText("Fournisseur actuel : Support", substring = true)
                .assertCountEquals(2)
            compose.onNodeWithTag("agent-save-bar").assertDoesNotExist()
            assertTrue(fixture.grantSaves.isEmpty())
        }
    }

    protected fun runContributionGrantSelectionJourney() {
        journey(release.id) { fixture ->
            fixture.alreadySuspended.set(true)
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support")

            compose
                .onNodeWithContentDescription("Accès à Support : selected")
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithContentDescription("Read messages (Outil)")
                .performScrollTo()
                .performClick()
            // Show the checked tool with its readable label and kind, above the next contribution.
            compose.onNodeWithContentDescription("Post messages (Commande)").performScrollTo()
            capture("agent-plugin-grants-editor")
            compose.onNodeWithText("Choisir les ressources").performScrollTo().performClick()
            compose.mainClock.autoAdvance = false
            waitForText("Team")
            compose
                .onNodeWithContentDescription("Type de ressource Channels")
                .performScrollTo()
                .performClick()
            waitForText("Team › #support")
            compose.mainClock.advanceTimeBy(500)
            compose.onNodeWithContentDescription("Team › #support").performScrollTo()
            capture("agent-plugin-grants-resource-picker")
            compose
                .onNodeWithContentDescription("Rechercher des ressources")
                .performTextInput("support")
            // The unfiltered page still shows its #support row until the search replaces it, and a
            // click on that row can land while the list is rebuilt. Only that page offers more: the
            // fixture's unfiltered Channels listing returns a next page, a search never does.
            compose.waitUntil(15000) {
                compose.mainClock.advanceTimeByFrame()
                compose
                    .onAllNodesWithText("Charger plus de ressources")
                    .fetchSemanticsNodes()
                    .isEmpty() &&
                    compose
                        .onAllNodesWithContentDescription("Team › #support")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Team › #support").performClick()
            waitForText("Team › #support et descendants")
            val resourceSearch = compose.onNodeWithContentDescription("Rechercher des ressources")
            resourceSearch.performTextClearance()
            resourceSearch.performTextInput("general")
            waitForText("Team › #general")
            compose.onNodeWithText("Team › #support et descendants").assertExists()
            compose
                .onNodeWithContentDescription("Type de ressource Servers")
                .performScrollTo()
                .performClick()
            resourceSearch.performTextClearance()
            waitForText("Team")
            compose.onNodeWithText("Team › #support et descendants").assertExists()
            compose
                .onNodeWithContentDescription("Type de ressource Channels")
                .performScrollTo()
                .performClick()
            resourceSearch.performTextInput("support")
            waitForText("Team › #support")
            compose.onNodeWithContentDescription("Team › #support").assertIsOn()
            compose.onNodeWithText("Terminé").performClick()
            compose.mainClock.autoAdvance = true
            compose.onNodeWithText("Team › #support et descendants").assertExists()
            compose.onNodeWithText("Team › #support et descendants").performScrollTo()
            compose.onNodeWithText("Choisir les ressources").performScrollTo()
            compose
                .onNodeWithContentDescription("Receive messages (Événement)")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("Toutes les ressources").assertExists()
            // The checked tool and hook each have a picker; reveal the hook's whole block.
            compose.onAllNodesWithText("Choisir les ressources").assertCountEquals(2)
            compose.onAllNodesWithText("Choisir les ressources").onLast().performScrollTo()
            capture("agent-plugin-grants-hook")
            compose
                .onNodeWithContentDescription(helpLabel("Ressources · Receive messages · Support"))
                .performScrollTo()
                .performClick()
            waitForText(
                "Choisissez une ressource pour restreindre cette contribution.",
                substring = true,
            )

            compose
                .onNodeWithContentDescription("Accès à Automation : full")
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithContentDescription("Fournir les identifiants depuis Automation")
                .performScrollTo()
                .performClick()
            compose
                .onAllNodesWithText("Fournisseur actuel : Automation", substring = true)
                .assertCountEquals(2)
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            // Beneficiaries open at the top; each instance change folds its details.
            compose.onNodeWithTag("agent-review-audience").assertIsDisplayed()
            compose
                .onNodeWithText("Ces nouveaux droits s’appliquent à :", substring = true)
                .assertIsDisplayed()
            compose.onNodeWithText("Grant UI · Support").assertExists()
            compose.onNodeWithText("Aucun accès → 2 contributions").assertExists()
            compose.onNodeWithText("Read messages (Outil) :", substring = true).assertDoesNotExist()
            compose
                .onNodeWithText(
                    "Toute personne pouvant utiliser cet agent peut exercer ses permissions à travers lui.",
                    substring = true,
                )
                .assertExists()
            compose.onNodeWithText("Aucun → Grant UI · Automation").assertExists()
            capture("agent-plugin-grants-audience-review")
            compose.onNodeWithContentDescription("Détails de Grant UI · Support").performClick()
            compose
                .onNodeWithText(
                    "Read messages (Outil) : Team › #support et ses descendants",
                    substring = true,
                )
                .performScrollTo()
                .assertExists()
            compose
                .onNodeWithText("Receive messages (Événement) : toutes les ressources")
                .assertExists()
            capture("agent-plugin-grants-review-details")
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.size == 1 }

            back()
            open(AgentSection.Plugins)
            waitForText("Team › #support et descendants")

            val body = fixture.grantSaves.single()
            val grants = body["grants"]!!.jsonArray
            val supportGrant =
                grants
                    .single {
                        it.jsonObject["instanceId"]!!.jsonPrimitive.content.endsWith("666666666666")
                    }
                    .jsonObject
            val automationGrant =
                grants
                    .single {
                        it.jsonObject["instanceId"]!!.jsonPrimitive.content.endsWith("777777777777")
                    }
                    .jsonObject
            val selected = supportGrant["access"]!!.jsonObject["contributions"]!!.jsonArray
            val tool =
                selected
                    .single { it.jsonObject["kind"]!!.jsonPrimitive.content == "tool" }
                    .jsonObject
            assertEquals("read", tool["name"]!!.jsonPrimitive.content)
            assertEquals(
                "channel",
                tool["resources"]!!
                    .jsonArray
                    .single()
                    .jsonObject["resourceType"]!!
                    .jsonPrimitive
                    .content,
            )
            assertEquals(
                "support",
                tool["resources"]!!.jsonArray.single().jsonObject["id"]!!.jsonPrimitive.content,
            )
            assertTrue(
                selected.any {
                    it.jsonObject["kind"]!!.jsonPrimitive.content == "hook" &&
                        it.jsonObject["name"]!!.jsonPrimitive.content == "message"
                }
            )
            assertEquals(
                "full",
                automationGrant["access"]!!.jsonObject["type"]!!.jsonPrimitive.content,
            )
            assertEquals(
                listOf("77777777-7777-4777-8777-777777777777"),
                body["runCredentialInstances"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertTrue(fixture.saved.isEmpty())
        }
    }

    @Test
    fun switchingToNativeExecutionStartsFromNoNodesAndIsReviewed() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            open(AgentSection.Nodes)
            waitForDescription("Exécuter ses conversations sur gpu-box")
            // A VM agent only sees VM machines.
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur desk-native")
                .assertDoesNotExist()
            compose
                .onNodeWithContentDescription("Exécution native sur l’hôte")
                .assertIsOff()
                .performClick()
            compose.onNodeWithText("Isolation plus faible qu’une VM").assertExists()
            compose
                .onNodeWithContentDescription("Toutes les machines VM, y compris futures")
                .assertDoesNotExist()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur Runner actuel")
                .assertDoesNotExist()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur gpu-box")
                .assertDoesNotExist()
            compose
                .onNodeWithContentDescription("Réserver desk-native en exclusivité")
                .assertIsNotEnabled()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur desk-native")
                .assertIsOff()
                .performClick()
            compose
                .onNodeWithContentDescription("Réserver desk-native en exclusivité")
                .assertIsEnabled()
                .performClick()
            back()
            compose
                .onNodeWithContentDescription(
                    "Machines, Exécution native · 1 sur 1 · exclusivité sur 1, modifié"
                )
                .assertExists()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            compose
                .onNodeWithText("Ajout : exécution native sur l’hôte", substring = true)
                .assertExists()
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            val access =
                fixture.saved.single().second["settings"]!!.jsonObject["access"]!!.jsonObject
            assertEquals(JsonPrimitive("native"), access["backend"])
            assertEquals(
                JsonArray(listOf(JsonPrimitive("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"))),
                access["nodes"],
            )
            assertEquals(
                JsonArray(listOf(JsonPrimitive("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"))),
                fixture.saved.single().second["settings"]!!.jsonObject["exclusiveNodes"],
            )
        }
    }

    @Test
    fun nativeAgentCanUseAllCurrentAndFutureNodes() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            open(AgentSection.Nodes)
            compose.waitUntil(15000) {
                compose
                    .onAllNodes(
                        hasContentDescription("Exécution native sur l’hôte") and isEnabled()
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Exécution native sur l’hôte").performClick()
            waitForDescription("Toutes les machines natives, y compris futures")
            compose
                .onNodeWithContentDescription("Toutes les machines natives, y compris futures")
                .assertIsOff()
                .performClick()
                .assertIsOn()
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithTag("agent-review").fetchSemanticsNodes().isNotEmpty()
            }
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            val access =
                fixture.saved.single().second["settings"]!!.jsonObject["access"]!!.jsonObject
            assertEquals(JsonPrimitive("native"), access["backend"])
            assertEquals(JsonNull, access["nodes"])
        }
    }

    @Test
    fun everyMcpConnectionCanBeChosenEvenBeforeAnyExists() {
        journey(
            "d3153f9f-724b-59c3-9614-ab78f231c4d3",
            prepare = { fixture ->
                fixture.agents.set(
                    fixture.agents.get().map {
                        if (it.id == "d3153f9f-724b-59c3-9614-ab78f231c4d3")
                            it.copy(access = it.access.copy(mcps = emptyList()))
                        else it
                    }
                )
            },
        ) { fixture ->
            open(AgentSection.Mcp)
            compose.onNodeWithText("Aucune connexion MCP").assertExists()
            compose.onNodeWithText("Toutes, y compris futures").performClick()
            compose
                .onNodeWithText("Les nouvelles connexions MCP seront accessibles dès leur ajout.")
                .assertExists()
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            assertEquals(
                JsonNull,
                fixture.saved
                    .single()
                    .second["settings"]!!
                    .jsonObject["access"]!!
                    .jsonObject["mcps"],
            )
        }
    }

    @Test
    fun untickingAConnectionKeepsItsToolRestrictionForWhenItIsGrantedAgain() {
        journey(
            "d3153f9f-724b-59c3-9614-ab78f231c4d3",
            prepare = { fixture ->
                fixture.mcps.set(
                    """[{"id":"linear","name":"Linear","url":"https://mcp.linear.invalid","signedIn":false,"tools":[{"name":"read"},{"name":"write"}]}]"""
                )
                fixture.agents.set(
                    fixture.agents.get().map {
                        if (it.id == "d3153f9f-724b-59c3-9614-ab78f231c4d3")
                            it.copy(
                                access =
                                    it.access.copy(
                                        mcps = listOf("linear"),
                                        mcpTools =
                                            build.cairn.contracts.McpTools(
                                                mapOf("linear" to listOf("read"))
                                            ),
                                    )
                            )
                        else it
                    }
                )
            },
        ) { fixture ->
            open(AgentSection.Mcp)
            waitForText("Linear")
            compose.onNodeWithText("Linear").performClick()
            compose.onNodeWithText("● 1 modification non enregistrée").assertExists()
            // Granted again, it comes back with its restriction: nothing left to save.
            compose.onNodeWithText("Linear").performClick()
            compose.onNodeWithTag("agent-save-bar").assertDoesNotExist()
            compose.onNodeWithText("Outils : 2 activés sur la connexion · 1 choisis").assertExists()
        }
    }

    @Test
    fun aFailedGrantReadAfterConflictCannotSaveTheStaleDraft() {
        journey(release.id) { fixture ->
            // Exercise a grant-write conflict, without selecting a separate profile reapproval.
            fixture.alreadySuspended.set(true)
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : full")
            compose
                .onNodeWithContentDescription("Accès à Support : full")
                .performScrollTo()
                .performClick()

            // Another owner removed grants and advanced the shared revision.
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.id == release.id)
                        it.copy(
                            description = "Changed elsewhere",
                            plugins = emptyList(),
                            revision = "r2",
                        )
                    else it
                }
            )
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            waitForText("Cet agent a été modifié ailleurs", substring = true)
            assertEquals(1, fixture.grantSaves.size)

            fixture.failGrantReads.set(true)
            compose.onNodeWithText("Recharger").performClick()
            waitForText("Plugin grant state unavailable", substring = true)
            compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
            assertEquals(
                "A retry must not overwrite the newer grant state.",
                1,
                fixture.grantSaves.size,
            )
        }
    }

    @Test
    fun conflictReloadUsesFreshPackageMappingAndKeepsDraftRetryableWhenCatalogFails() {
        val support = "66666666-6666-4666-8666-666666666666"
        val automation = "77777777-7777-4777-8777-777777777777"
        val review = "88888888-8888-4888-8888-888888888888"
        journey(
            release.id,
            prepare = { fixture ->
                fixture.grantState[release.id] =
                    build.cairn.contracts.AgentPluginGrants(
                        release.id,
                        listOf(
                            build.cairn.contracts.PluginInstanceGrant(
                                build.cairn.contracts.PluginGrantAccess.A(),
                                support,
                            )
                        ),
                        release.revision,
                        listOf(support),
                    )
            },
        ) { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : full")
            compose
                .onNodeWithContentDescription("Accès à Automation : full")
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithContentDescription("Fournir les identifiants depuis Automation")
                .performScrollTo()
                .performClick()

            val reviewConnection =
                PluginConnection(
                    id = review,
                    pluginId = "grant-ui",
                    name = "Review",
                    settings = JsonObject(emptyMap()),
                    status = PluginStatus(state = "ready"),
                    usage = PluginUsage(),
                    enabled = true,
                )
            fixture.pluginCatalog.set(
                fixture.pluginCatalog
                    .get()
                    .copy(connections = fixture.pluginCatalog.get().connections + reviewConnection)
            )
            fixture.grantState[release.id] =
                build.cairn.contracts.AgentPluginGrants(
                    release.id,
                    listOf(
                        build.cairn.contracts.PluginInstanceGrant(
                            build.cairn.contracts.PluginGrantAccess.A(),
                            support,
                        ),
                        build.cairn.contracts.PluginInstanceGrant(
                            build.cairn.contracts.PluginGrantAccess.A(),
                            review,
                        ),
                    ),
                    "r2",
                    listOf(review),
                )
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.id == release.id)
                        it.copy(plugins = listOf(support, review), revision = "r2")
                    else it
                }
            )
            fixture.conflict.set(true)

            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            waitForText("Cet agent a été modifié ailleurs", substring = true)

            fixture.failPlugins.set(true)
            compose.onNodeWithText("Recharger").performClick()
            waitForText("Plugins indisponibles", substring = true)
            compose.onNodeWithText("Recharger").assertIsEnabled()
            compose
                .onNodeWithContentDescription("Fournir les identifiants depuis Automation")
                .assertDoesNotExist()
            compose.onNodeWithContentDescription("Accès à Support : full").assertDoesNotExist()

            fixture.failPlugins.set(false)
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Recharger").fetchSemanticsNodes().isEmpty()
            }
            waitForDescription("Accès à Review : full")
            compose
                .onNodeWithContentDescription("Fournir les identifiants depuis Automation")
                .assertIsOn()
            compose
                .onNodeWithContentDescription("Fournir les identifiants depuis Review")
                .assertIsOff()

            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.isNotEmpty() }
            assertEquals(
                listOf(automation),
                fixture.grantSaves.last()["runCredentialInstances"]!!.jsonArray.map {
                    it.jsonPrimitive.content
                },
            )
        }
    }

    @Test
    fun removedContributionCanBeRevokedWithoutDroppingOtherPluginGrants() {
        val support = "66666666-6666-4666-8666-666666666666"
        val staleTool = PluginContributionGrant("tool", "read", emptyList())
        val command = PluginContributionGrant("command", "post", emptyList())
        val credentials = PluginContributionGrant("runCredentials", "", emptyList())
        journey(
            release.id,
            prepare = { fixture ->
                fixture.pluginCatalog.set(
                    catalog.copy(
                        packages =
                            catalog.packages.map { entry ->
                                if (entry.id == "grant-ui")
                                    entry.copy(
                                        manifest = entry.manifest!!.copy(tools = emptyList())
                                    )
                                else entry
                            }
                    )
                )
                fixture.grantState[release.id] =
                    build.cairn.contracts.AgentPluginGrants(
                        release.id,
                        listOf(
                            build.cairn.contracts.PluginInstanceGrant(
                                PluginGrantAccess.B(listOf(staleTool, command, credentials)),
                                support,
                            )
                        ),
                        release.revision,
                        listOf(support),
                    )
            },
        ) { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : selected")
            compose
                .onNodeWithContentDescription("Retirer l’accès obsolète Read (Outil)")
                .performScrollTo()
                .assertExists()
            compose
                .onNodeWithText("contributions que ce plugin ne fournit plus", substring = true)
                .assertExists()
            compose
                .onNodeWithContentDescription("Retirer l’accès obsolète Read (Outil)")
                .performClick()
            compose
                .onNodeWithContentDescription("Retirer l’accès obsolète Read (Outil)")
                .assertDoesNotExist()
            compose.onNodeWithText("Post messages").assertExists()

            back()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.size == 1 }
            val saved = fixture.grantSaves.single()
            val grant = saved["grants"]!!.jsonArray.single().jsonObject
            val contributions = grant["access"]!!.jsonObject["contributions"]!!.jsonArray
            assertEquals(
                listOf("command", "runCredentials"),
                contributions.map { it.jsonObject["kind"]!!.jsonPrimitive.content },
            )
            assertEquals(
                listOf(support),
                saved["runCredentialInstances"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
        }
    }

    @Test
    fun removedResourceTypeIsShownAsStaleUntilItsRestrictionIsRemoved() {
        val support = "66666666-6666-4666-8666-666666666666"
        val read =
            PluginContributionGrant(
                "tool",
                "read",
                listOf(PluginResourceRef("support", "channel")),
            )
        journey(
            release.id,
            prepare = { fixture ->
                fixture.pluginCatalog.set(
                    catalog.copy(
                        packages =
                            catalog.packages.map { entry ->
                                if (entry.id == "grant-ui")
                                    entry.copy(
                                        manifest =
                                            entry.manifest!!.copy(
                                                tools =
                                                    entry.manifest.tools.map {
                                                        it.copy(resourceFields = emptyList())
                                                    }
                                            )
                                    )
                                else entry
                            }
                    )
                )
                fixture.grantState[release.id] =
                    build.cairn.contracts.AgentPluginGrants(
                        release.id,
                        listOf(
                            build.cairn.contracts.PluginInstanceGrant(
                                PluginGrantAccess.B(listOf(read)),
                                support,
                            )
                        ),
                        release.revision,
                        emptyList(),
                    )
            },
        ) {
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : selected")
            compose
                .onNodeWithText(
                    "Certaines restrictions enregistrées ne correspondent plus",
                    substring = true,
                )
                .assertExists()
            compose.onNodeWithText("Sans restriction de ressource.").assertDoesNotExist()
            capture("agent-plugin-grants-stale-resource")
            compose
                .onNodeWithContentDescription(
                    "Retirer la restriction obsolète Read messages Channels · support"
                )
                .performScrollTo()
                .performClick()
            compose.waitUntil(5000) {
                compose
                    .onAllNodesWithContentDescription(
                        "Retirer la restriction obsolète Read messages Channels · support"
                    )
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            waitForText("Sans restriction de ressource.")
        }
    }

    @Test
    fun aGrantReadFailureShowsPluginAccessAsUnavailableInOverview() {
        journey(
            release.id,
            prepare = { fixture ->
                fixture.failGrantReads.set(true)
            },
        ) {
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription("Secrets & plugins, Indisponible, à corriger")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithContentDescription("Secrets & plugins, Indisponible, à corriger")
                .assertExists()
            compose.onNodeWithText("Aucun accès").assertDoesNotExist()
        }
    }

    @Test
    fun resourcePickerCapsRootsAtTheBackendLimitButAllowsRemoval() {
        assertEquals(100, MAX_PLUGIN_RESOURCE_ROOTS_PER_CONTRIBUTION)
        assertTrue(canSelectPluginResourceRoot(99, alreadySelected = false))
        assertFalse(canSelectPluginResourceRoot(100, alreadySelected = false))
        assertTrue(canSelectPluginResourceRoot(100, alreadySelected = true))
    }

    @Test
    fun aFailedReReadOnReloadMakesPluginsUnknown() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Release bot")
            back()
            fixture.conflict.set(true)
            fixture.failPlugins.set(true)
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            waitForText("Cet agent a été modifié ailleurs", substring = true)
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Recharger").fetchSemanticsNodes().isEmpty()
            }
            // Known before, unknown now: never shown as it was.
            open(AgentSection.Plugins)
            waitForText("Impossible de charger les plugins", substring = true)
            compose.onNodeWithContentDescription("Accès à Production").assertDoesNotExist()
        }
    }

    @Test
    fun pluginGrantEditorIsDisabledWhileConflictReloadReadsGrants() {
        journey(release.id) { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : none")
            back()
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Release bot draft")
            fixture.conflict.set(true)
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            waitForText("Cet agent a été modifié ailleurs", substring = true)

            back()
            open(AgentSection.Plugins)
            waitForDescription("Accès à Support : none")
            val barrier = GrantReadBarrier()
            fixture.grantReadBarrier.set(barrier)
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(10000) { barrier.started.count == 0L }
            compose.onNodeWithContentDescription("Accès à Support : none").assertIsNotEnabled()
            barrier.release.countDown()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Recharger").fetchSemanticsNodes().isEmpty()
            }
            fixture.grantReadBarrier.set(null)
            compose.onNodeWithContentDescription("Accès à Support : none").assertIsEnabled()
        }
    }

    @Test
    fun workspaceRevisionRefreshReloadsPluginGrantsBeforeEditing() {
        val support = "66666666-6666-4666-8666-666666666666"
        val general = PluginResourceRef("general", "channel")
        val previousGrant =
            PluginContributionGrant(
                "tool",
                "read",
                listOf(PluginResourceRef("support", "channel")),
            )
        val refreshedRevision = "remote-agent-revision"
        journey(
            release.id,
            prepare = { fixture ->
                fixture.grantState[release.id] =
                    build.cairn.contracts.AgentPluginGrants(
                        release.id,
                        listOf(
                            build.cairn.contracts.PluginInstanceGrant(
                                PluginGrantAccess.B(listOf(previousGrant)),
                                support,
                            )
                        ),
                        release.revision,
                        emptyList(),
                    )
            },
        ) { fixture ->
            open(AgentSection.Plugins)
            waitForText("Team › #support et descendants")

            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.id == release.id) it.copy(revision = refreshedRevision) else it
                }
            )
            fixture.grantState[release.id] =
                build.cairn.contracts.AgentPluginGrants(
                    release.id,
                    listOf(
                        build.cairn.contracts.PluginInstanceGrant(
                            PluginGrantAccess.B(
                                listOf(previousGrant.copy(resources = listOf(general)))
                            ),
                            support,
                        )
                    ),
                    refreshedRevision,
                    emptyList(),
                )
            fixture.refreshWorkspace.get()!!.invoke()

            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Team › #general et descendants")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Team › #support et descendants").assertDoesNotExist()

            compose
                .onNodeWithContentDescription("Receive messages (Événement)")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.size == 1 }

            val saved = fixture.grantSaves.single()
            val grants = saved["grants"]!!.jsonArray
            val selected = grants.single {
                it.jsonObject["instanceId"]!!.jsonPrimitive.content == support
            }
            val contributions =
                selected.jsonObject["access"]!!.jsonObject["contributions"]!!.jsonArray
            assertTrue(
                contributions.any {
                    it.jsonObject["kind"]!!.jsonPrimitive.content == "tool" &&
                        it.jsonObject["name"]!!.jsonPrimitive.content == "read" &&
                        it.jsonObject["resources"]!!.jsonArray.any {
                            it.jsonObject["id"]!!.jsonPrimitive.content == "general"
                        }
                }
            )
            assertTrue(
                contributions.any {
                    it.jsonObject["kind"]!!.jsonPrimitive.content == "hook" &&
                        it.jsonObject["name"]!!.jsonPrimitive.content == "message"
                }
            )
        }
    }

    @Test
    fun pluginGrantsStayAsTheyAreWhenTheCatalogFailsToLoad() {
        journey(
            "d3153f9f-724b-59c3-9614-ab78f231c4d3",
            prepare = { fixture ->
                fixture.failPlugins.set(true)
                fixture.agents.set(
                    fixture.agents.get().map {
                        if (it.id == "d3153f9f-724b-59c3-9614-ab78f231c4d3")
                            it.copy(plugins = listOf("11111111-1111-4111-8111-111111111111"))
                        else it
                    }
                )
            },
        ) { fixture ->
            // Nothing is reported missing while the catalog is unknown.
            compose.onNodeWithText("point à vérifier", substring = true).assertDoesNotExist()
            open(AgentSection.Plugins)
            waitForText("Impossible de charger les plugins", substring = true)
            compose.onNodeWithText("1 instance accordée :").assertExists()
            compose.onNodeWithText("11111111-1111-4111-8111-111111111111").assertExists()
            compose.onNodeWithText("Retirer").assertDoesNotExist()
            compose.onNodeWithText("Instance supprimée").assertDoesNotExist()

            fixture.failPlugins.set(false)
            compose.onNodeWithText("Réessayer").performClick()
            waitForDescription("Accès à Production")
            compose.onNodeWithContentDescription("Accès à Production").assertIsOn()
            compose
                .onNodeWithText("Impossible de charger les plugins", substring = true)
                .assertDoesNotExist()
        }
    }

    @Test
    fun aReplayedCreationReportsFailedLatestEditsAndAFailedReload() {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Nouvel agent")
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)

            // Edited meanwhile: the replay recovers the agent, then its update is rejected.
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Agent de release")
            back()
            fixture.rejectUpdate.set(true)
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText(
                "Agent enregistré, mais les dernières modifications n’ont pas été enregistrées. Réessayez.",
                substring = true,
            )
            assertFalse(left.get())

            // The update is saved, but the workspace reload fails: it is reported, not swallowed.
            fixture.failRefresh.set(true)
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Agent enregistré, mais le rechargement a échoué. Réessayez.")
            assertFalse(left.get())

            // Retrying only reloads.
            fixture.failRefresh.set(false)
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            compose.waitUntil(15000) { left.get() }
            assertEquals(
                listOf(
                    "/agents",
                    "/agents",
                    "/agents/625c462a-fcff-5985-b84a-e212b3ac665d",
                    "/agents/625c462a-fcff-5985-b84a-e212b3ac665d",
                ),
                fixture.saved.map { it.first },
            )
            assertEquals(
                listOf("Agent de release"),
                fixture.agents
                    .get()
                    .filter { it.id == "625c462a-fcff-5985-b84a-e212b3ac665d" }
                    .map { it.name },
            )
        }
    }

    @Test
    fun nodeAccessCannotChangeUntilTheMachinesLoad() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3", prepare = { it.failNodes.set(true) }) {
            fixture ->
            // Summaries computed from machines do not pretend there are none.
            waitForDescription("Machines, Non chargé")
            compose.onNodeWithContentDescription("Pouvoirs spéciaux, Non chargé").assertExists()
            open(AgentSection.Nodes)
            waitForText("Impossible de charger les machines", substring = true)
            compose
                .onNodeWithContentDescription("Toutes les machines VM, y compris futures")
                .assertIsNotEnabled()
            compose.onNodeWithContentDescription("Exécution native sur l’hôte").assertIsNotEnabled()
            // What the agent holds is listed as saved, not as a guessed machine with a status.
            compose.onNodeWithText("Exécution autorisée sur : $LOCAL_NODE_ID").assertExists()
            compose
                .onNodeWithContentDescription("Exécuter ses conversations sur Runner actuel")
                .assertDoesNotExist()

            fixture.failNodes.set(false)
            compose.onNodeWithText("Réessayer").performClick()
            waitForDescription("Exécuter ses conversations sur gpu-box")
            compose
                .onNodeWithText("Impossible de charger les machines", substring = true)
                .assertDoesNotExist()
            compose
                .onNodeWithContentDescription("Toutes les machines VM, y compris futures")
                .assertIsEnabled()
        }
    }

    @Test
    fun aHeldGrantOnAnUngrantablePluginIsShownAndCanBeRemoved() {
        // The Discord package gives agents nothing: an old grant on its bot is kept but useless.
        journey(
            "d3153f9f-724b-59c3-9614-ab78f231c4d3",
            prepare = { fixture ->
                fixture.agents.set(
                    fixture.agents.get().map {
                        if (it.id == "d3153f9f-724b-59c3-9614-ab78f231c4d3")
                            it.copy(plugins = listOf("33333333-3333-4333-8333-333333333333"))
                        else it
                    }
                )
            },
        ) { fixture ->
            waitForText("⚠ 1 point à vérifier")
            open(AgentSection.Plugins)
            waitForDescription("Retirer #support")
            compose.onNodeWithText("Accès conservé, mais sans effet.").assertExists()
            compose
                .onNodeWithContentDescription(helpLabel("#support · Discord"))
                .performScrollTo()
                .performClick()
            waitForText("Ce plugin ne donne plus d’accès aux agents", substring = true)
            compose
                .onNodeWithContentDescription("Retirer #support")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("Indisponible").assertDoesNotExist()
            back()
            compose.onNodeWithText("⚠ 1 point à vérifier").assertDoesNotExist()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.isNotEmpty() }
            assertTrue(fixture.grantSaves.single()["grants"]!!.jsonArray.isEmpty())
        }
    }

    @Test
    fun unsavedChangesAskBeforeLeavingAndAConflictKeepsTheDraft() {
        journey("d3153f9f-724b-59c3-9614-ab78f231c4d3") { fixture ->
            // Without changes, back leaves at once.
            compose.runOnIdle { checkNotNull(backDispatcher).onBackPressed() }
            compose.waitUntil(5000) { left.get() }
            left.set(false)

            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Release bot")
            compose.runOnIdle { checkNotNull(backDispatcher).onBackPressed() }
            compose.onNodeWithTag("agent-overview").assertExists()
            compose.runOnIdle { checkNotNull(backDispatcher).onBackPressed() }
            waitForText("Quitter sans enregistrer ?")
            compose.onNodeWithText("La modification non enregistrée sera perdue.").assertExists()
            compose.onNodeWithText("Continuer").performClick()
            assertFalse(left.get())
            compose.onNodeWithText("● 1 modification non enregistrée").assertExists()

            // Someone else saved meanwhile: the draft stays and can be reapplied on top.
            fixture.conflict.set(true)
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.id == "d3153f9f-724b-59c3-9614-ab78f231c4d3")
                        it.copy(
                            description = "Changée ailleurs",
                            timeoutMinutes = 45,
                            revision = "r2",
                        )
                    else it
                }
            )
            compose.onNodeWithText("Enregistrer").performClick()
            // The preview reports the delegation answering as this agent.
            confirmReview()
            waitForText("Cet agent a été modifié ailleurs", substring = true)
            compose.onNodeWithText("● 1 modification non enregistrée").assertExists()
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Recharger").fetchSemanticsNodes().isEmpty() &&
                    compose
                        .onAllNodes(hasText("Enregistrer") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
            }
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) {
                fixture.saved.size == 2 &&
                    compose.onAllNodesWithTag("agent-save-bar").fetchSemanticsNodes().isEmpty()
            }
            val body = fixture.saved.last().second
            assertEquals(
                "Release bot",
                body["settings"]!!.jsonObject["name"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "Changée ailleurs",
                body["settings"]!!.jsonObject["description"]!!.jsonPrimitive.content,
            )
            // The untouched time limit takes the newer value instead of restoring the old one.
            assertEquals(45, body["settings"]!!.jsonObject["timeoutMinutes"]!!.jsonPrimitive.int)
            assertEquals("r2", body["revision"]!!.jsonPrimitive.content)

            // Discarding restores the saved agent.
            open(AgentSection.Advanced)
            compose.onNodeWithText("Sans limite de temps").performClick()
            back()
            compose.onNodeWithText("Annuler").performClick()
            compose.onNodeWithTag("agent-save-bar").assertDoesNotExist()
        }
    }

    @Test
    fun anInvalidTimeLimitStaysEditableUntilCorrected() {
        journey(release.id) { fixture ->
            open(AgentSection.Advanced)
            compose.onNodeWithText("Sans limite de temps").performClick()
            compose.onNodeWithText("Limite en minutes (1–720)").performTextReplacement("900")
            waitForText("Saisissez une limite entre 1 et 720 minutes.")
            compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
            compose.onNodeWithText("Limite en minutes (1–720)").performTextReplacement("720")
            back()
            compose.onNodeWithText("Enregistrer").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            assertEquals(
                720,
                fixture.saved
                    .last()
                    .second["settings"]!!
                    .jsonObject["timeoutMinutes"]!!
                    .jsonPrimitive
                    .int,
            )
        }
    }

    @Test
    fun creatingAnAgentReviewsItsPluginGrant() {
        journey("") { fixture ->
            open(AgentSection.Plugins)
            waitForDescription("Accès à Production")
            compose
                .onNodeWithContentDescription("Accès à Production")
                .performScrollTo()
                .performClick()
            back()
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Agent de révision")
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Vérifier avant d’enregistrer")
            waitForText("1Password · Production")
            waitForText("Aucun accès → Accès complet")
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            compose.waitUntil(15000) { fixture.grantSaves.isNotEmpty() }
            val profileSettings = fixture.saved.single().second["settings"]!!.jsonObject
            val savedGrants = fixture.grantSaves.single()
            assertTrue(profileSettings["plugins"]!!.jsonArray.isEmpty())
            assertTrue(savedGrants["runCredentialInstances"]!!.jsonArray.isEmpty())
            assertEquals(1, savedGrants["grants"]!!.jsonArray.size)
        }
    }

    @Test
    fun administrationCannotChangeDuringAConfirmedSave() {
        journey("") { fixture ->
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire")
            back()
            open(AgentSection.Powers)
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().performClick()
            val label = "Accorder les droits administrateur natifs"
            compose.onNodeWithText(label).performScrollTo().performClick()
            val previous = fixture.server.dispatcher
            val started = CountDownLatch(1)
            val release = CountDownLatch(1)
            fixture.server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        if (request.path?.contains("/model-availability") == true) {
                            started.countDown()
                            check(release.await(20, TimeUnit.SECONDS))
                        }
                        return previous.dispatch(request)
                    }
                }
            try {
                compose.onNodeWithText("Créer l’agent").performClick()
                confirmReview()
                compose.waitUntil(15000) { started.count == 0L }
                compose.onNodeWithText(label).assertIsOn().assertIsNotEnabled()
                compose.onNodeWithText("Gérer l’installation Cairn").assertIsNotEnabled()
            } finally {
                release.countDown()
            }
            compose.waitUntil(15000) { left.get() }
            assertTrue(
                fixture.agents
                    .get()
                    .single { it.name == "Gestionnaire" }
                    .access
                    .agentAdministration == true
            )
        }
    }

    @Test
    fun aNameEditCannotBypassRecoveryOfConcurrentPluginGrants() {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire")
            back()
            open(AgentSection.Plugins)
            waitForDescription("Accès à Production")
            compose
                .onNodeWithContentDescription("Accès à Production")
                .performScrollTo()
                .performClick()
            back()
            open(AgentSection.Powers)
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().performClick()
            compose
                .onNodeWithText("Accorder les droits administrateur natifs")
                .performScrollTo()
                .performClick()
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)

            val id = fixture.saved.single().second["creationId"]!!.jsonPrimitive.content
            val supplier = "44444444-4444-4444-8444-444444444444"
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.name == "Gestionnaire")
                        it.copy(id = id, revision = "c2", plugins = listOf(supplier))
                    else it
                }
            )
            fixture.grantState[id] =
                build.cairn.contracts.AgentPluginGrants(
                    id,
                    listOf(
                        build.cairn.contracts.PluginInstanceGrant(
                            build.cairn.contracts.PluginGrantAccess.A(),
                            supplier,
                        )
                    ),
                    "c2",
                    listOf(supplier),
                )
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            waitForText("Agent retrouvé", substring = true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire 2")
            back()
            compose.onNodeWithText("Créer l’agent").assertIsNotEnabled()
            assertTrue(fixture.grantSaves.isEmpty())

            compose.onNodeWithText("Recharger").performClick()
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            compose.waitUntil(15000) { fixture.grantSaves.isNotEmpty() }
            val saved = fixture.grantSaves.single()
            assertEquals(2, saved["grants"]!!.jsonArray.size)
            assertEquals(
                supplier,
                saved["runCredentialInstances"]!!.jsonArray.single().jsonPrimitive.content,
            )
        }
    }

    @Test
    fun lostCreationCannotUndoAdministrationGrantedElsewhere() {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire")
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.name == "Gestionnaire")
                        it.copy(
                            revision = "c2",
                            access =
                                it.access.copy(installation = true, agentAdministration = true),
                        )
                    else it
                }
            )
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Cet agent a été modifié ailleurs", substring = true)
            assertEquals(listOf("/agents", "/agents"), fixture.saved.map { it.first })
            assertTrue(
                fixture.agents
                    .get()
                    .single { it.name == "Gestionnaire" }
                    .access
                    .agentAdministration == true
            )
        }
    }

    @Test
    fun recoveringAnAdministratorCannotRestoreBrowserAccessRevokedElsewhere() =
        recoverBrowser(false)

    @Test
    fun recoveringWhenBothEditorsDisableAdministrationPreservesRevocations() = recoverBrowser(true)

    private fun recoverBrowser(disableAdministration: Boolean) {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire")
            back()
            open(AgentSection.Powers)
            for (label in
                listOf(
                    "Gérer l’installation Cairn",
                    "Accorder les droits administrateur natifs",
                    "Navigateur (Patchright)",
                )) {
                compose.onNodeWithText(label).performScrollTo().performClick()
            }
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)
            val id = fixture.saved.single().second["creationId"]!!.jsonPrimitive.content
            val createdAgent = fixture.agents.get().single { it.name == "Gestionnaire" }
            assertTrue(createdAgent.access.browser)
            if (disableAdministration) {
                open(AgentSection.Powers)
                compose
                    .onNodeWithText("Accorder les droits administrateur natifs")
                    .performScrollTo()
                    .performClick()
                back()
            }
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.id == createdAgent.id)
                        it.copy(
                            id = id,
                            revision = "c2",
                            access =
                                it.access.copy(
                                    browser = false,
                                    agentAdministration = !disableAdministration,
                                ),
                        )
                    else it
                }
            )
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            waitForText("Cet agent a été modifié ailleurs", substring = true)
            assertEquals(1, fixture.saved.size)
            val recovered = fixture.agents.get().single { it.id == id }
            assertEquals(!disableAdministration, recovered.access.agentAdministration == true)
            assertFalse(recovered.access.browser)

            fixture.allowed.set(listOf("member-ada"))
            fixture.browserProfiles[id] =
                build.cairn.contracts.AgentBrowserProfile(
                    agentId = id,
                    enabled = false,
                    hasProfile = true,
                    inUse = false,
                    sizeBytes = 4096,
                    revision = "rev-1",
                    updatedAt = 1_700_000_000_000,
                    lastUsedAt = 1_700_000_000_000,
                )
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Recharger").fetchSemanticsNodes().isEmpty()
            }
            open(AgentSection.Powers)
            compose.onNodeWithText("Profil navigateur persistant").assertDoesNotExist()
            compose
                .onNodeWithText("Navigateur (Patchright)")
                .performScrollTo()
                .assertIsOff()
                .performClick()
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("ada@example.test", substring = true)
        }
    }

    @Test
    fun aLostCreationReplyPreservesTheOwnersSubsequentRevocation() {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire")
            back()
            // The first attempt never arrives. The reviewed retry commits but loses its reply.
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)
            fixture.agents.set(fixture.agents.get().filterNot { it.name == "Gestionnaire" })
            fixture.loseCreation.set(true)
            open(AgentSection.Powers)
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().performClick()
            compose
                .onNodeWithText("Accorder les droits administrateur natifs")
                .performScrollTo()
                .performClick()
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)
            assertEquals(2, fixture.saved.size)
            val id = fixture.saved.last().second["creationId"]!!.jsonPrimitive.content
            assertEquals(id, fixture.saved.first().second["creationId"]!!.jsonPrimitive.content)
            assertTrue(
                fixture.agents
                    .get()
                    .single { it.name == "Gestionnaire" }
                    .access
                    .agentAdministration == true
            )
            fixture.agents.set(
                fixture.agents.get().map {
                    if (it.name == "Gestionnaire") it.copy(id = id) else it
                }
            )
            open(AgentSection.Powers)
            compose
                .onNodeWithText("Accorder les droits administrateur natifs")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().performClick()
            back()
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Recharger")
            compose.onNodeWithText("Recharger").performClick()
            waitForEnabled("Créer l’agent")
            open(AgentSection.Powers)
            compose
                .onNodeWithText("Accorder les droits administrateur natifs")
                .performScrollTo()
                .assertIsOff()
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().assertIsOff()
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            compose.waitUntil(15000) { left.get() }
            val saved = fixture.agents.get().single { it.id == id }
            assertFalse(saved.access.installation)
            assertFalse(saved.access.agentAdministration == true)
        }
    }

    @Test
    fun aRetryNeverPostsAnAdministrationGrantThatWasTurnedOff() {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Gestionnaire")
            back()
            open(AgentSection.Powers)
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().performClick()
            compose
                .onNodeWithText("Accorder les droits administrateur natifs")
                .performScrollTo()
                .performClick()
            back()
            compose.onNodeWithText("Créer l’agent").performClick()
            confirmReview()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)
            // Model a lost request that never reached the durable store.
            fixture.agents.set(fixture.agents.get().filterNot { it.name == "Gestionnaire" })
            open(AgentSection.Powers)
            compose
                .onNodeWithText("Accorder les droits administrateur natifs")
                .performScrollTo()
                .performClick()
            compose.onNodeWithText("Gérer l’installation Cairn").performScrollTo().performClick()
            back()
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            compose.waitUntil(15000) { left.get() }
            val grants =
                fixture.saved
                    .filter { it.first == "/agents" }
                    .map {
                        it.second["settings"]!!
                            .jsonObject["access"]!!
                            .jsonObject["agentAdministration"] == JsonPrimitive(true)
                    }
            assertEquals(listOf(true, false), grants)
        }
    }

    @Test
    fun creationRetriesKeepOneAgentAfterALostResponseAndAConflict() {
        journey("") { fixture ->
            fixture.loseCreation.set(true)
            // A new agent starts without access: the owner grants what it needs.
            compose.onNodeWithContentDescription("Projets, Aucun").assertExists()
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Nouvel agent")
            back()

            // The response is lost after the server created the agent.
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Sauvegarde de l’agent non confirmée", substring = true)
            capture("agent-creation-uncertain")

            // The retry replays the same creation identity, then updates that agent from the
            // revision it was created with: a change made elsewhere meanwhile is a conflict.
            fixture.conflict.set(true)
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            waitForText("Cet agent a été modifié ailleurs", substring = true)
            assertEquals("c1", fixture.saved[2].second["revision"]!!.jsonPrimitive.content)

            // Reloading keeps the draft; a further edit is saved from the created revision.
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Recharger").fetchSemanticsNodes().isEmpty()
            }
            open(AgentSection.Identity)
            compose.onNodeWithText("Nom").performTextReplacement("Agent de release")
            back()
            waitForEnabled("Créer l’agent")
            compose.onNodeWithText("Créer l’agent").performClick()
            compose.waitUntil(15000) { left.get() }
            assertEquals("625c462a-fcff-5985-b84a-e212b3ac665d", created.get())
            val requests = fixture.saved.map { it.first }
            assertEquals(
                listOf(
                    "/agents",
                    "/agents",
                    "/agents/625c462a-fcff-5985-b84a-e212b3ac665d",
                    "/agents/625c462a-fcff-5985-b84a-e212b3ac665d",
                ),
                requests,
            )
            assertEquals("c1", fixture.saved[3].second["revision"]!!.jsonPrimitive.content)
            val creation = fixture.saved[0].second
            assertEquals(creation["creationId"], fixture.saved[1].second["creationId"])
            assertNotNull(creation["creationId"])
            assertFalse("revision" in creation)
            val access = creation["settings"]!!.jsonObject["access"]!!.jsonObject
            assertEquals(JsonArray(emptyList()), access["projects"])
            assertEquals(JsonArray(emptyList()), access["skills"])
            assertEquals(JsonArray(emptyList()), access["mcps"])
            assertFalse("github" in access)
            assertEquals(JsonArray(listOf(JsonPrimitive(LOCAL_NODE_ID))), access["nodes"])
            assertEquals(
                "Agent de release",
                fixture.saved[3].second["settings"]!!.jsonObject["name"]!!.jsonPrimitive.content,
            )
            assertEquals(
                listOf("Agent de release"),
                fixture.agents
                    .get()
                    .filter { it.id == "625c462a-fcff-5985-b84a-e212b3ac665d" }
                    .map { it.name },
            )
        }
    }

    @Test
    fun patchrightBrowserAccessReviewStatusAndProfileDeletion() {
        journey(
            release.id,
            prepare = { fixture ->
                fixture.browserProfiles[release.id] =
                    build.cairn.contracts.AgentBrowserProfile(
                        agentId = release.id,
                        enabled = false,
                        hasProfile = true,
                        inUse = false,
                        sizeBytes = 4096,
                        revision = "rev-1",
                        updatedAt = 1_700_000_000_000,
                        lastUsedAt = 1_700_000_000_000,
                    )
            },
        ) { fixture ->
            open(AgentSection.Powers)
            // Stored encrypted profile status and delete confirmation dialog.
            waitForText("Archive chiffrée : 4.0 Kio", substring = true)
            compose
                .onNodeWithText("Supprimer le profil")
                .performScrollTo()
                .assertIsEnabled()
                .performClick()
            waitForText("Supprimer le profil navigateur ?", substring = true)
            compose.onNodeWithText("Confirmer").performClick()
            compose.waitUntil(15000) { fixture.browserProfileDeletes == listOf(release.id) }
            waitForText("Aucun profil enregistré.", substring = true)

            // Enabling Patchright browser is an elevated right that requires review before saving.
            compose.onNodeWithText("Navigateur (Patchright)").performScrollTo().performClick()
            waitForEnabled("Enregistrer")
            compose.onNodeWithText("Enregistrer").performClick()
            waitForText("Ajout : navigateur Patchright.", substring = true)
            confirmReview()
            compose.waitUntil(15000) { fixture.saved.isNotEmpty() }
            assertEquals(
                JsonPrimitive(true),
                fixture.saved
                    .last()
                    .second["settings"]!!
                    .jsonObject["access"]!!
                    .jsonObject["browser"],
            )
        }
    }

    @Test
    fun patchrightBrowserProfileDeleteDisabledWhileInUse() {
        // While a conversation holds the profile lease, deletion stays disabled.
        journey(
            release.id,
            prepare = { fixture ->
                fixture.browserProfiles[release.id] =
                    build.cairn.contracts.AgentBrowserProfile(
                        agentId = release.id,
                        enabled = true,
                        hasProfile = true,
                        inUse = true,
                        sizeBytes = 2048,
                        revision = "rev-2",
                        updatedAt = 1_700_000_000_000,
                        lastUsedAt = 1_700_000_000_000,
                    )
            },
        ) { _ ->
            open(AgentSection.Powers)
            waitForText("en cours d’utilisation", substring = true)
            compose.onNodeWithText("Supprimer le profil").performScrollTo().assertIsNotEnabled()
        }
    }
}
