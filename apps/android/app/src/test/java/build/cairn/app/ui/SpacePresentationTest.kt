package build.cairn.app.ui

import build.cairn.app.data.*
import build.cairn.contracts.AntigravityQuota
import build.cairn.contracts.AntigravityQuotaWindow
import java.time.LocalDate
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SpacePresentationTest {
    private val node =
        ExecutionNode(
            id = "67096815-500d-5d8e-94fc-396f75f5aedf",
            name = "Desktop",
            accepting = true,
            status = "online",
            executionReady = true,
            lastSeen = 0,
            capabilities =
                NodeCapabilities(
                    cpu = 8,
                    memoryMiB = 16384,
                    diskMiB = 65536,
                    os = "linux",
                    arch = "x86_64",
                    kvm = true,
                    backend = "firecracker",
                    diskTotalMiB = 65536,
                ),
            agents = listOf(NodeAgent(id = "a", name = "Main", allNodes = false)),
            createdAt = 0,
            revision = "fixture",
            limits = NodeResources(cpu = 1, memoryMiB = 256, diskMiB = 128),
            storage = NodeStoragePolicy(),
            staleDisks = StaleDisks(count = 0, diskMiB = 0),
            slots = 4,
            availableSlots = 3,
            occupiedSlots = 1,
        )

    private fun server(id: String, state: String, enabled: Boolean = true) =
        Mcp(
            id = id,
            name = id,
            enabled = enabled,
            state = state,
            auth = "none",
            hasToken = false,
            checkedAt = null,
            enabledTools = null,
            signedIn = false,
            transport = "http",
            url = "https://mcp.example.test/$id",
        )

    private fun connections(required: List<String>, vararg used: String) =
        ConnectionSummary(used.toSet(), AccountsView(accounts = emptyList(), required = required))

    @Test
    fun `machines tell which take work and how much more`() {
        assertEquals("Aucune machine", nodesSummary(ObservedNodes.of(emptyList())))
        assertEquals(
            "Aucune machine",
            nodesSummary(ObservedNodes.of(listOf(node.copy(revoked = true)))),
        )
        assertEquals("1 prête · 3 places libres", nodesSummary(ObservedNodes.of(listOf(node))))
        val offline = node.copy(id = "5f0c7d1e-0f0a-4c0e-8f61-0d2f3b1f7a11", status = "offline")
        assertEquals(
            "2 prêtes · 1 hors ligne · 6 places libres",
            nodesSummary(
                ObservedNodes.of(
                    listOf(node, node.copy(id = "5f0c7d1e-0f0a-4c0e-8f61-0d2f3b1f7a12"), offline)
                )
            ),
        )
        assertEquals("Aucune prête · 1 hors ligne", nodesSummary(ObservedNodes.of(listOf(offline))))
    }

    @Test
    fun `a machine short of memory takes no work whatever slots it has left`() {
        val loaded = node.copy(pressure = "memory")
        assertEquals("Aucune prête · 1 chargée", nodesSummary(ObservedNodes.of(listOf(loaded))))
        assertEquals(
            "1 prête · 1 chargée · 3 places libres",
            nodesSummary(
                ObservedNodes.of(
                    listOf(node, loaded.copy(id = "5f0c7d1e-0f0a-4c0e-8f61-0d2f3b1f7a12"))
                )
            ),
        )
    }

    @Test
    fun `servers whose last reading failed are no longer told healthy`() {
        val listed = listOf(server("ok", "connected"))
        assertEquals(listed, knownServers(listed, loaded = false, answered = false))
        assertNull(knownServers(emptyList(), loaded = false, answered = false))
        assertNull(knownServers(listed, loaded = true, answered = false))
        assertEquals(listed, knownServers(listed, loaded = true, answered = true))
        assertEquals(emptyList<Mcp>(), knownServers(emptyList(), loaded = true, answered = true))
    }

    @Test
    fun `a quota is told as current only when it is known and recent`() {
        fun account(provider: String = "claude", left: Double? = null, stale: Boolean = false) =
            Account(
                id = "$provider-$left-$stale",
                provider = provider,
                name = provider,
                state = "ready",
                remainingPercent = left,
                stale = stale,
            )
        fun left(vararg accounts: Account) =
            ConnectionSummary(emptySet(), AccountsView(accounts = accounts.toList()))
                .remaining(accounts.first().provider)
        assertNull(left(account()))
        assertEquals(QuotaLeft(40.0, stale = false), left(account(left = 40.0)))
        // The old figure may no longer be true.
        assertEquals(
            QuotaLeft(40.0, stale = false),
            left(account(left = 90.0, stale = true), account(left = 40.0)),
        )
        assertEquals(QuotaLeft(90.0, stale = true), left(account(left = 90.0, stale = true)))
        val google =
            account("antigravity")
                .copy(
                    antigravityQuota =
                        AntigravityQuota(
                            windows =
                                listOf(
                                    AntigravityQuotaWindow(
                                        id = "weekly",
                                        label = "Weekly · Gemini Models",
                                        remainingPercent = 3.0,
                                    )
                                )
                        )
                )
        assertEquals(QuotaLeft(3.0, stale = false), left(google))
    }

    @Test
    fun `an account is asked for only when an agent runs on it`() {
        assertEquals(
            emptyList<SpaceAlert>(),
            spaceAlerts(connections(listOf("claude"), "codex"), null, emptyList(), null),
        )
        val alert =
            spaceAlerts(connections(listOf("claude"), "claude"), null, emptyList(), null).single()
        assertEquals("connections", alert.route)
        assertEquals("Compte Claude Code requis", alert.detail)
    }

    @Test
    fun `a machine that went offline is not an alert, one in trouble is`() {
        val none = connections(emptyList())
        val offline = node.copy(status = "offline")
        assertEquals(
            0,
            spaceAlerts(none, null, emptyList(), ObservedNodes.of(listOf(node, offline))).size,
        )
        val broken = node.copy(capabilities = node.capabilities.copy(kvm = false))
        val alert = spaceAlerts(none, null, emptyList(), ObservedNodes.of(listOf(broken))).single()
        assertEquals("nodes", alert.route)
        assertEquals("KVM indisponible", alert.detail)
    }

    @Test
    fun `a built-in runner that stopped answering is no longer ready`() {
        val runner = node.copy(local = true, status = "local", lastSeen = 1_000)
        val first = ObservedNodes.of(listOf(runner), now = 0)
        assertEquals("1 prête · 3 places libres", nodesSummary(first))
        val answering =
            ObservedNodes.of(listOf(runner.copy(lastSeen = 61_000)), first, now = 60_000)
        assertEquals("1 prête · 3 places libres", nodesSummary(answering))
        // The server keeps listing it as it last was.
        val silent = ObservedNodes.of(listOf(runner), first, now = 60_000)
        assertEquals("Aucune prête", nodesSummary(silent))
        assertEquals(
            "nodes",
            spaceAlerts(connections(emptyList()), null, emptyList(), silent).single().route,
        )
    }

    @Test
    fun `a server that cannot connect is an alert, a disabled one is not`() {
        val servers =
            listOf(
                server("ok", "connected"),
                server("off", "error", enabled = false),
                server("ko", "error"),
            )
        val alert = spaceAlerts(connections(emptyList()), null, servers, null).single()
        assertEquals("mcps/ko", alert.route)
    }

    @Test
    fun `a plugin asks for the owner only when someone requests access or it fails`() {
        fun catalog(state: String, requests: Int, approval: String) =
            PluginCatalog(
                capabilities = emptyList(),
                connections =
                    listOf(
                        PluginConnection(
                            id = "bot",
                            pluginId = "discord",
                            name = "Bot",
                            enabled = true,
                            settings = JsonObject(emptyMap()),
                            status = PluginStatus(state = state),
                            usage = PluginUsage(),
                            requests = List(requests) { PluginRequest(id = "r$it", name = "U$it") },
                        )
                    ),
                packages =
                    listOf(
                        PluginEntry(
                            id = "discord",
                            builtin = true,
                            manifest =
                                PluginManifest(
                                    name = "Discord",
                                    id = "discord",
                                    version = "1.0.0",
                                    apiVersion = 2,
                                    capabilities = emptyList(),
                                ),
                            status = approval,
                            active = null,
                            setup = null,
                            versions = emptyList(),
                        )
                    ),
            )
        fun alerts(state: String, requests: Int = 0, approval: String = "active") =
            spaceAlerts(
                connections(emptyList()),
                catalog(state, requests, approval),
                emptyList(),
                null,
            )
        assertEquals(0, alerts("connected").size)
        val asked = alerts("connected", requests = 2).single()
        assertEquals("plugins/discord", asked.route)
        assertEquals("2 demandes d’accès", asked.detail)
        assertEquals("plugins/discord", alerts("needs_review").single().route)
        val unapproved = alerts("connected", approval = "needs_approval").single()
        assertEquals("À approuver", unapproved.detail)
    }

    @Test
    fun `names are listed until they no longer fit`() {
        assertEquals("", namesSummary(emptyList()))
        assertEquals("A, B, C", namesSummary(listOf("A", "B", "C")))
        assertEquals("A, B et 2 autres", namesSummary(listOf("A", "B", "C", "D")))
    }

    @Test
    fun `skills tell their scope and those to fix`() {
        assertEquals("Aucun skill", skillsSummary(emptyList()))
        val skill = Skill(name = "tdd", description = "")
        assertEquals("1 global", skillsSummary(listOf(skill)))
        assertEquals(
            "2 globaux · 1 de projet · 1 à corriger",
            skillsSummary(listOf(skill, skill.copy(valid = false), skill.copy(scope = "p"))),
        )
    }

    @Test
    fun `a project shows what most needs its reader`() {
        val now = 1_700_000_000_000
        fun chat(
            id: String,
            status: String = "idle",
            questions: Long = 0,
            unread: Boolean = false,
        ) =
            Chat(
                id = id,
                title = id,
                agentName = "Agent",
                status = status,
                pendingQuestions = questions,
                unread = unread,
                updatedAt = now - 1000,
            )
        fun activity(vararg chats: Chat) = projectActivity(buildFeed(chats.toList(), now = now))
        val unread = chat("a", "succeeded", unread = true)
        val running = chat("b", "running")
        assertNull(activity())
        assertNull(activity(chat("c", "succeeded")))
        assertEquals("1 à lire", activity(unread))
        assertEquals("1 en cours", activity(running, unread))
        assertEquals("1 question", activity(running, unread, chat("d", questions = 1)))
        assertEquals("1 à traiter", activity(running, unread, chat("e", "failed")))
    }

    @Test
    fun `a project lists the rules that start work in it`() {
        fun rule(id: String, vararg projects: String) =
            JsonObject(
                mapOf(
                    "id" to JsonPrimitive(id),
                    "startedProjectIds" to JsonArray(projects.map(::JsonPrimitive)),
                )
            )
        val rules = listOf(rule("a", "website"), rule("b"), rule("c", "api", "website"))
        assertEquals(
            listOf("a", "c"),
            projectRules(rules, "website")?.map { it.text("id") },
        )
        assertNull(projectRules(null, "website"))
        assertFalse(rulesHideProjects(rules))
        assertFalse(rulesHideProjects(null))
        // An installation not updated yet does not tell where its rules start work.
        val old = JsonObject(mapOf("id" to JsonPrimitive("d")))
        assertEquals(emptyList<JsonObject>(), projectRules(listOf(old), "website"))
        assertTrue(rulesHideProjects(listOf(old)))
    }

    @Test
    fun `the audit log names recent days`() {
        val today = LocalDate.of(2026, 12, 23)
        assertEquals("Aujourd’hui", auditDay(today, today))
        assertEquals("Hier", auditDay(today.minusDays(1), today))
        assertEquals("Lundi 21 décembre 2026", auditDay(today.minusDays(2), today))
    }
}
