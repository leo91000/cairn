package build.cairn.app.data

import build.cairn.contracts.NativeModeRequest
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentEditingTest {
    @Test
    fun acpRefreshCannotOfferAnInstanceFromAStaleInventory() {
        val catalog =
            ModelCatalog(connected = true, models = listOf(CodingAgentModel(model = "work/fast")))
        val workspace = Workspace(modelCatalogs = mapOf(ACP to catalog, "opencode" to catalog))
        assertTrue(workspace.cachedModelCatalog(ACP).models.isEmpty())
        assertEquals(catalog, workspace.modelCatalog(ACP))
        assertEquals(catalog, workspace.cachedModelCatalog("opencode"))
    }

    @Test
    fun acpTargetsRequireMachineAccessAndLinuxX64Vm() {
        val vm = gpu.copy(capabilities = gpu.capabilities.copy(os = LINUX, arch = "x86_64"))
        val other = mac.copy(capabilities = vm.capabilities)
        val native = desk.copy(capabilities = vm.capabilities.copy(backend = NATIVE_BACKEND))
        val choices = listOf(vm, other, native)
        val account = newAgent().copy(provider = ACP)
        assertTrue(account.acpTargets(choices).isEmpty())
        val allowed = account.copy(access = account.access.copy(nodes = listOf(vm.id, native.id)))
        assertEquals(listOf(vm), allowed.acpTargets(choices))
        assertTrue(allowed.acpTargets(listOf(gpu)).isEmpty())
        val grok =
            allowed.copy(
                name = "Studio",
                model = "personal/grok-build[default]",
                access = allowed.access.copy(backend = NATIVE_BACKEND),
            )
        assertEquals(listOf(native), grok.acpTargets(choices))
        assertTrue(agentErrors(AgentDraft(grok)).isEmpty())
        assertTrue(
            AgentSection.Nodes in agentErrors(AgentDraft(grok.copy(model = "personal/grok-build")))
        )
    }

    @Test
    fun acpNeedsAnExplicitInstanceAndIsolatedYoloAccessWithoutFallback() {
        val draft = newAgent().copy(name = "Studio", provider = ACP)
        assertEquals(
            setOf(AgentSection.Engine, AgentSection.Nodes),
            agentErrors(AgentDraft(draft)).keys,
        )
        val chosen =
            draft.copy(model = "work/fast", access = draft.access.copy(backend = VM_BACKEND))
        assertTrue(agentErrors(AgentDraft(chosen)).isEmpty())
        val restricted = chosen.copy(access = chosen.access.copy(sandbox = "read-only"))
        assertEquals(setOf(AgentSection.Sandbox), agentErrors(AgentDraft(restricted)).keys)
        for ((provider, backup) in listOf(ACP to "codex", "codex" to ACP)) {
            val invalid =
                chosen.copy(provider = provider, fallback = AgentFallback(provider = backup))
            assertEquals(setOf(AgentSection.Engine), agentErrors(AgentDraft(invalid)).keys)
        }
    }

    @Test
    fun installationRevocationWinsOverConcurrentAdministrationInEitherDirection() {
        val base = agent.copy(access = agent.access.copy(installation = true))
        val granted = base.copy(access = base.access.copy(agentAdministration = true))
        val revoked = base.copy(access = base.access.copy(installation = false))
        for (merged in
            listOf(rebaseAgent(base, granted, revoked), rebaseAgent(base, revoked, granted))) {
            assertFalse(merged.access.installation)
            assertEquals(false, merged.access.agentAdministration)
        }
    }

    @Test
    fun togglingAdministrationBackOffPreservesAnIndependentGrant() {
        val base =
            agent.copy(access = agent.access.copy(installation = true, agentAdministration = null))
        val mine =
            base.copy(name = "Changed", access = base.access.copy(agentAdministration = false))
        val newer = base.copy(access = base.access.copy(agentAdministration = true))
        val result = rebaseAgent(base, mine, newer)
        assertEquals(mine.name, result.name)
        assertEquals(true, result.access.agentAdministration)
        assertEquals(false, rebaseAgent(newer, mine, newer).access.agentAdministration)
    }

    private val gpu =
        ExecutionNode(
            id = "475328ca-1491-5a74-abfb-fb52c2e04160",
            name = "gpu-box",
            accepting = true,
            status = "online",
            executionReady = true,
            createdAt = 0,
            revision = "fixture",
            capabilities =
                NodeCapabilities(
                    os = "",
                    arch = "",
                    cpu = 1,
                    memoryMiB = 128,
                    diskMiB = 128,
                    kvm = false,
                    backend = "firecracker",
                    diskTotalMiB = 128,
                ),
            limits = NodeResources(cpu = 1, memoryMiB = 256, diskMiB = 128),
            storage = NodeStoragePolicy(),
            staleDisks = StaleDisks(count = 0, diskMiB = 0),
        )

    private val mac =
        ExecutionNode(
            id = "17ce976c-733b-5e32-9840-7888af8907c0",
            name = "mac-mini",
            status = "offline",
            createdAt = 0,
            revision = "fixture",
            capabilities =
                NodeCapabilities(
                    os = "",
                    arch = "",
                    cpu = 1,
                    memoryMiB = 128,
                    diskMiB = 128,
                    kvm = false,
                    backend = "firecracker",
                    diskTotalMiB = 128,
                ),
            limits = NodeResources(cpu = 1, memoryMiB = 256, diskMiB = 128),
            storage = NodeStoragePolicy(),
            staleDisks = StaleDisks(count = 0, diskMiB = 0),
        )

    private val desk =
        ExecutionNode(
            id = "aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503",
            name = "desk-native",
            status = "online",
            capabilities =
                NodeCapabilities(
                    backend = NATIVE_BACKEND,
                    os = "",
                    arch = "",
                    cpu = 1,
                    memoryMiB = 128,
                    diskMiB = 128,
                    kvm = false,
                    diskTotalMiB = 128,
                ),
            createdAt = 0,
            revision = "fixture",
            limits = NodeResources(cpu = 1, memoryMiB = 256, diskMiB = 128),
            storage = NodeStoragePolicy(),
            staleDisks = StaleDisks(count = 0, diskMiB = 0),
        )

    private val nodes = listOf(gpu, mac)
    private val projects =
        listOf(
            Project("2450c72e-6174-56da-b0fc-b06868e8e8e5", "cairn"),
            Project("6501040b-e89b-5102-9fa7-24510fb014c8", "SheetOM"),
        )
    private val catalog =
        PluginCatalog(
            packages =
                listOf(
                    PluginEntry(
                        id = "onepassword",
                        manifest =
                            PluginManifest(
                                id = "onepassword",
                                name = "1Password",
                                agentAccess = PluginAgentAccess(description = "Lecture seule"),
                                version = "1.0.0",
                                apiVersion = 2,
                                capabilities = emptyList(),
                            ),
                        builtin = false,
                        status = "active",
                        active = null,
                        setup = null,
                        versions = emptyList(),
                    ),
                    PluginEntry(
                        id = "discord",
                        manifest =
                            PluginManifest(
                                id = "discord",
                                name = "Discord",
                                version = "1.0.0",
                                apiVersion = 2,
                                capabilities = emptyList(),
                            ),
                        builtin = false,
                        status = "active",
                        active = null,
                        setup = null,
                        versions = emptyList(),
                    ),
                ),
            connections =
                listOf(
                    PluginConnection(
                        id = "prod",
                        pluginId = "onepassword",
                        name = "Production",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                    PluginConnection(
                        id = "staging",
                        pluginId = "onepassword",
                        name = "Staging",
                        enabled = false,
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                    ),
                    PluginConnection(
                        id = "bot",
                        pluginId = "discord",
                        name = "#support",
                        agentId = "d3153f9f-724b-59c3-9614-ab78f231c4d3",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    ),
                ),
            capabilities = emptyList(),
        )
    private val agent =
        Agent(
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            createdAt = 0,
            id = "d3153f9f-724b-59c3-9614-ab78f231c4d3",
            name = "Release engineer",
            revision = "r1",
            access =
                AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    skills = null,
                    mcps = null,
                    nodes = listOf(LOCAL_NODE_ID, "475328ca-1491-5a74-abfb-fb52c2e04160"),
                    projects =
                        listOf(
                            "2450c72e-6174-56da-b0fc-b06868e8e8e5",
                            "6501040b-e89b-5102-9fa7-24510fb014c8",
                        ),
                ),
        )
    private val resources = AgentResources(projects, nodes = nodes, catalog = catalog)

    private val emptyPreview =
        AgentPreview(runs = AgentPreviewRuns(queued = 0, running = 0), delegations = emptyList())

    private val newlySuspended =
        AgentDelegationEffect(
            name = "",
            pluginId = "",
            enabled = true,
            alreadySuspended = false,
            blocked = null,
            id = "new",
            suspended = true,
        )

    @Test
    fun saveBodySendsExplicitAllSelectionsRevisionAndReapprovals() {
        val body =
            agentSaveBody(
                agent.copy(
                    access = agent.access.copy(nodes = null, skills = null),
                    plugins = listOf("prod"),
                ),
                listOf("bot"),
            )
        val access = body["settings"]!!.jsonObject["access"]!!.jsonObject
        assertEquals(JsonNull, access["nodes"])
        assertEquals(JsonNull, access["skills"])
        assertEquals(JsonNull, access["mcps"])
        assertEquals(2, access["projects"]!!.jsonArray.size)
        assertEquals(
            "prod",
            body["settings"]!!.jsonObject["plugins"]!!.jsonArray.single().jsonPrimitive.content,
        )
        assertFalse("plugins" in access)
        assertFalse("exclusiveNodes" in access)
        assertEquals("r1", body["revision"]!!.jsonPrimitive.content)
        assertEquals(
            "bot",
            body["review"]!!
                .jsonObject["reapproveDelegations"]!!
                .jsonArray
                .single()
                .jsonPrimitive
                .content,
        )
        assertFalse("avatar" in body)

        val created =
            agentSaveBody(
                Agent(
                    exclusiveNodes = emptyList(),
                    plugins = emptyList(),
                    id = "00000000-0000-4000-8000-000000000000",
                    revision = "",
                    createdAt = 0,
                    access =
                        AccessPolicy(
                            mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                            projects = null,
                            skills = null,
                            mcps = null,
                        ),
                    name = "New",
                )
            )
        assertEquals(JsonPrimitive(""), created["revision"])
        assertTrue(created["review"]!!.jsonObject["reapproveDelegations"]!!.jsonArray.isEmpty())
    }

    @Test
    fun exclusiveNeedsExecutionAndStoppingExecutionDropsIt() {
        val granted = agent.withExclusive("475328ca-1491-5a74-abfb-fb52c2e04160", true)
        assertEquals(listOf(gpu), granted.effectiveExclusive(nodes))
        assertEquals("2 sur 3 · exclusivité sur 1", nodesSummary(granted, nodes))

        val stopped = granted.withNodeRun("475328ca-1491-5a74-abfb-fb52c2e04160", false)
        assertEquals(listOf(LOCAL_NODE_ID), stopped.access.nodes)
        assertTrue(stopped.exclusiveNodes.isEmpty())
        assertEquals("Runner actuel seulement", nodesSummary(stopped, nodes))

        // Legacy data: an exclusive grant where the agent cannot run is inactive and reported.
        val legacy = stopped.copy(exclusiveNodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"))
        assertTrue(legacy.effectiveExclusive(nodes).isEmpty())
        assertEquals(AgentSection.Nodes, agentIssues(legacy, resources).single().section)

        // "All nodes" counts every node as executable; turning it off keeps today's machines.
        val all = legacy.copy(access = legacy.access.withAllNodes(true, nodes))
        assertEquals(listOf(gpu), all.effectiveExclusive(nodes))
        assertEquals(
            listOf(
                LOCAL_NODE_ID,
                "475328ca-1491-5a74-abfb-fb52c2e04160",
                "17ce976c-733b-5e32-9840-7888af8907c0",
            ),
            all.access.withAllNodes(false, nodes).nodes,
        )
    }

    @Test
    fun machineSelectionsKeepTheDraftIntactBeyondTheLimitAndAllowRemovals() {
        val remote = List(100) { gpu.copy(id = java.util.UUID(1L, it.toLong()).toString()) }
        val all = agent.copy(access = agent.access.copy(nodes = null))
        // The current runner counts too. Never silently drop a machine to fit the selection.
        assertEquals(all, all.withAllNodes(false, remote))
        val selected = all.withAllNodes(false, remote.dropLast(1))
        val ids = listOf(LOCAL_NODE_ID) + remote.dropLast(1).map { it.id }
        assertEquals(ids, selected.access.nodes)
        val extra = remote.last().id
        assertEquals(selected, selected.withNodeRun(extra, true))
        val swapped = selected.withNodeRun(LOCAL_NODE_ID, false).withNodeRun(extra, true)
        assertEquals(remote.map { it.id }, swapped.access.nodes)

        val full = all.copy(exclusiveNodes = ids, nodePriorities = ids)
        assertEquals(full, full.withExclusive(extra, true))
        assertEquals(full, full.withNodePriority(extra))
        val reserved = full.withExclusive(LOCAL_NODE_ID, false).withExclusive(extra, true)
        assertEquals(remote.map { it.id }, reserved.exclusiveNodes)
    }

    @Test
    fun summariesUseTheSharedWording() {
        assertEquals("Tous, y compris futurs", selectionSummary(null, 12))
        assertEquals("Toutes, y compris futures", selectionSummary(null, 12, feminine = true))
        assertEquals("3 sur 12", selectionSummary(listOf("a", "b", "c"), 12))
        assertEquals("Aucun", selectionSummary(emptyList(), 12))
        assertEquals("", pluginSummary(agent, catalog))
        assertEquals(
            "1Password : 2 comptes",
            pluginSummary(agent.copy(plugins = listOf("prod", "staging")), catalog),
        )
        assertEquals(
            "review · Global",
            skillLabel(Skill(name = "review", scope = "global"), projects),
        )
        assertEquals(
            "lint · cairn",
            skillKeyLabel("2450c72e-6174-56da-b0fc-b06868e8e8e5/lint", projects),
        )
        assertEquals("Limite : 120 min", timeoutSummary(120))
    }

    @Test
    fun changesAreCountedPerSetting() {
        val draft = AgentDraft(agent)
        assertTrue(agentChanges(agent, draft).isEmpty())

        val edited =
            draft.copy(
                agent =
                    agent.copy(
                        name = "Releases",
                        plugins = listOf("prod"),
                        exclusiveNodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
                    )
            )
        val changes = agentChanges(agent, edited)
        assertEquals(
            listOf(AgentSection.Identity, AgentSection.Plugins, AgentSection.Nodes),
            changes,
        )
        assertEquals("3 modifications non enregistrées", changesLabel(changes.size))
        assertTrue(agentErrors(edited).isEmpty())
    }

    @Test
    fun agentTextLimitsCountUnicodeCodePoints() {
        fun atLimit(limit: Int) = "a".repeat(limit - 1) + "🚀"

        val valid =
            agent.copy(
                name = atLimit(100),
                description = atLimit(500),
                instructions = atLimit(20000),
                model = atLimit(100),
            )
        assertTrue(agentErrors(AgentDraft(valid)).isEmpty())
        assertTrue(agentErrors(AgentDraft(valid.copy(name = " ${valid.name}\u0085"))).isEmpty())

        for (invalid in
            listOf(
                valid.copy(name = valid.name + "a"),
                valid.copy(name = valid.name + "\u001C"),
                valid.copy(description = valid.description + "a"),
                valid.copy(instructions = valid.instructions + "a"),
            )) {
            assertEquals(setOf(AgentSection.Identity), agentErrors(AgentDraft(invalid)).keys)
        }
        val invalidModel = valid.copy(model = valid.model + "a")
        assertEquals(setOf(AgentSection.Engine), agentErrors(AgentDraft(invalidModel)).keys)
    }

    @Test
    fun aFallbackIsAnEngineChangeThatRebasesAndIsRemovedOutLoud() {
        val claude = AgentFallback(provider = "claude", model = "opus")
        val removed = AgentFallback(provider = null)
        val saved = agent.copy(fallback = claude)

        // Removing a saved one is said; one never saved is only left out.
        assertEquals(removed, withFallback(saved, saved, null).fallback)
        assertNull(withFallback(saved, agent, null).fallback)
        assertNull(saved.copy(fallback = removed).chosenFallback)

        for ((base, edited) in
            listOf(
                agent to saved,
                saved to saved.copy(fallback = claude.copy(model = "sonnet")),
                saved to saved.copy(fallback = removed),
            )) {
            assertTrue(profileChanged(base, edited))
            assertEquals(listOf(AgentSection.Engine), agentChanges(base, AgentDraft(edited)))
            assertEquals(edited.fallback, agentSettings(edited).fallback)
        }
        assertFalse(profileChanged(agent, agent.copy(fallback = removed)))
        assertTrue(agentChanges(agent, AgentDraft(agent.copy(fallback = removed))).isEmpty())

        val renamed = agent.copy(name = "Changed")
        assertEquals(claude, rebaseAgent(agent, renamed, saved).fallback)
        assertEquals(claude, rebaseAgent(agent, saved, renamed).fallback)
        assertEquals(
            removed,
            rebaseAgent(saved, saved.copy(fallback = removed), saved.copy(name = "Changed"))
                .fallback,
        )
    }

    @Test
    fun oneCodingAgentNeedsTwoNamedModels() {
        fun problem(provider: String, model: String, fallback: AgentFallback) =
            agentErrors(
                AgentDraft(agent.copy(provider = provider, model = model, fallback = fallback))
            )[AgentSection.Engine]

        val sol = AgentFallback(provider = "codex", model = "gpt-6-sol")
        assertNull(problem("claude", "", AgentFallback(provider = "codex")))
        assertNull(problem("codex", "gpt-6-luna", sol))
        assertEquals("Choisissez un autre modèle de secours.", problem("codex", "gpt-6-sol", sol))
        val unnamed =
            "Pour un secours avec le même assistant de code, choisissez les deux modèles par leur nom."
        assertEquals(unnamed, problem("codex", "", sol))
        assertEquals(unnamed, problem("codex", "gpt-6-sol", AgentFallback(provider = "codex")))
    }

    @Test
    fun invalidDraftsPointToTheirSection() {
        val invalid = AgentDraft(agent.copy(name = " "), timeout = "900")
        val errors = agentErrors(invalid)
        assertEquals(setOf(AgentSection.Identity, AgentSection.Advanced), errors.keys)
        assertEquals(
            listOf(AgentSection.Identity, AgentSection.Advanced),
            agentChanges(agent, invalid),
        )
        assertEquals(AgentSection.Nodes, sectionOfError("Exclusive agent missing."))
        assertEquals(
            AgentSection.Plugins,
            sectionOfError("A selected plugin instance no longer exists."),
        )
        // Two accounts of a package whose runs use their credentials: the server's refusal is
        // shown in the plugin grants.
        assertEquals(
            AgentSection.Plugins,
            sectionOfError(
                "Grant one GitHub instance per agent: its runs use that instance's credentials."
            ),
        )
        assertNull(sectionOfError("Something else"))
    }

    @Test
    fun reviewListsPowersSecretsAndWorkAReductionStops() {
        val edited =
            agent.copy(
                access =
                    agent.access.copy(
                        projects = listOf("2450c72e-6174-56da-b0fc-b06868e8e8e5"),
                        installation = true,
                    ),
                exclusiveNodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
                plugins = listOf("prod"),
            )
        val preview =
            AgentPreview(
                runs = AgentPreviewRuns(queued = 2, running = 1),
                delegations =
                    listOf(
                        AgentDelegationEffect(
                            enabled = true,
                            alreadySuspended = false,
                            blocked = null,
                            id = "bot",
                            pluginId = "discord",
                            name = "#support",
                            suspended = true,
                        )
                    ),
            )
        val lines = agentReview(agent, edited, resources, preview)
        assertEquals(
            listOf(ReviewKind.Power, ReviewKind.Power, ReviewKind.Access, ReviewKind.Reduction),
            lines.map { it.kind },
        )
        assertTrue(lines[0].text.startsWith("Ajout : réservation exclusive sur gpu-box."))
        assertEquals(
            "Ajout : 1Password « Production », effectif immédiatement, y compris dans les conversations en cours.",
            lines[2].text,
        )
        assertEquals(
            "Retrait : projet « SheetOM ». 2 exécutions en file et 1 conversation en cours ne pourront pas continuer avec les anciens accès.",
            lines[3].text,
        )
        assertTrue(needsReview(lines, preview))
        assertEquals(listOf("bot"), preview.suspendedDelegations().map { it.id })

        // A harmless change saves directly.
        val renamed = agent.copy(name = "Renamed")
        val quiet = agentReview(agent, renamed, resources, emptyPreview)
        assertTrue(quiet.isEmpty())
        assertFalse(needsReview(quiet, emptyPreview))

        // A reduction that stops no work is listed but does not require the review.
        val reduced =
            agentReview(
                agent,
                agent.copy(
                    access =
                        agent.access.copy(projects = listOf("2450c72e-6174-56da-b0fc-b06868e8e8e5"))
                ),
                resources,
                emptyPreview,
            )
        assertEquals(listOf(ReviewKind.Reduction), reduced.map { it.kind })
        assertFalse(needsReview(reduced, emptyPreview))
    }

    @Test
    fun delegationIsAReviewedPower() {
        val granted = agent.copy(access = agent.access.copy(delegation = true))
        val added = agentReview(agent, granted, resources, emptyPreview)
        assertEquals(ReviewKind.Power, added.single().kind)
        assertTrue(added.single().text.startsWith("Ajout : délégation de tâches."))
        assertEquals(listOf("délégation de tâches"), agentReductions(granted, agent, resources))
        assertEquals(
            JsonPrimitive(false),
            agentSaveBody(agent)["settings"]!!.jsonObject["access"]!!.jsonObject["delegation"],
        )
        assertEquals(
            JsonPrimitive(true),
            agentSaveBody(granted)["settings"]!!.jsonObject["access"]!!.jsonObject["delegation"],
        )
    }

    @Test
    fun browserIsAReviewedPower() {
        val granted = agent.copy(access = agent.access.copy(browser = true))
        val added = agentReview(agent, granted, resources, emptyPreview)
        assertEquals(ReviewKind.Power, added.single().kind)
        assertTrue(added.single().text.startsWith("Ajout : navigateur Patchright."))
        assertEquals(listOf("navigateur Patchright"), agentReductions(granted, agent, resources))
        assertEquals(
            JsonPrimitive(false),
            agentSaveBody(agent)["settings"]!!.jsonObject["access"]!!.jsonObject["browser"],
        )
        assertEquals(
            JsonPrimitive(true),
            agentSaveBody(granted)["settings"]!!.jsonObject["access"]!!.jsonObject["browser"],
        )
        assertEquals(listOf(AgentSection.Powers), agentChanges(agent, AgentDraft(granted)))
        assertEquals(AgentSection.Powers, sectionOfError("Browser profile is currently in use"))
    }

    @Test
    fun reviewListsAccountsAndHookRulesThatReceiveNewRights() {
        val original = agent.copy(plugins = emptyList())
        val edited = original.copy(plugins = listOf("prod"))
        val audience =
            AgentReviewAudience(
                accounts = listOf("owner@example.com", "member@example.com"),
                hookRules = emptyList(),
            )

        val line = agentReview(original, edited, resources, null, audience).last()

        assertEquals(ReviewKind.Audience, line.kind)
        assertEquals(
            "Ces nouveaux droits s’appliquent à : owner@example.com, member@example.com. Règles de hook pouvant utiliser cet agent : aucune configurée.",
            line.text,
        )
    }

    @Test
    fun aSharedAgentCannotAdministerAgentsForMembers() {
        val original = agent.copy(access = agent.access.copy(installation = true))
        val audience = AgentReviewAudience(listOf("owner@example.com", "member@example.com"))
        for (delegation in listOf(false, true)) {
            val edited =
                original.copy(
                    access =
                        original.access.copy(agentAdministration = true, delegation = delegation)
                )
            val line = agentReview(original, edited, resources, null, audience).last().text
            assertTrue(line.contains("le propriétaire est le seul auteur"))
            assertTrue(
                line.contains(
                    "Comptes ayant accès à cet agent : owner@example.com, member@example.com"
                )
            )
            assertFalse(line.contains("Ces nouveaux droits s’appliquent"))
        }
    }

    @Test
    fun reviewAudienceIncludesTheOwnerAllowedMembersAndPendingFormerMembers() {
        val rows =
            listOf(
                AgentAccessRow("member", "member@example.com", known = true, allowed = true),
                AgentAccessRow("private", "private@example.com", known = true, allowed = false),
                AgentAccessRow("former", "Ancien membre", known = false, allowed = true),
            )

        assertEquals(
            listOf(
                "owner@example.com",
                "member@example.com",
                "Ancien membre (accès jusqu’à vérification)",
            ),
            agentReviewAudience("owner@example.com", rows).accounts,
        )
    }

    @Test
    fun reviewListsEveryRemovedGrantAndPower() {
        val granted =
            agent.copy(
                access = agent.access.copy(installation = true),
                exclusiveNodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
                plugins = listOf("prod"),
            )
        assertEquals(
            listOf(
                "réservation exclusive sur « gpu-box »",
                "1Password « Production »",
                "gestion de l’installation",
            ),
            agentReductions(granted, agent, resources),
        )
        val lines = agentReview(granted, agent, resources, emptyPreview)
        assertEquals(
            "Retrait : réservation exclusive sur « gpu-box », 1Password « Production », gestion de l’installation.",
            lines.single().text,
        )
        assertEquals(ReviewKind.Reduction, lines.single().kind)

        // "All" turned into a choice of nothing says so.
        val everything = agent.copy(access = agent.access.copy(skills = null, mcps = null))
        assertEquals(
            listOf("plus aucune skill", "plus aucune connexion MCP"),
            agentReductions(
                everything,
                everything.copy(
                    access = everything.access.copy(skills = emptyList(), mcps = emptyList())
                ),
                resources,
            ),
        )
        val everywhere = agent.copy(access = agent.access.copy(nodes = null))
        assertEquals(
            listOf("plus aucune machine"),
            agentReductions(
                everywhere,
                everywhere.copy(access = everywhere.access.copy(nodes = emptyList())),
                resources,
            ),
        )
    }

    @Test
    fun onlyNarrowerMcpToolChoicesAreReviewedAsRestrictions() {
        val chosen =
            agent.copy(
                access =
                    agent.access.copy(
                        mcps = null,
                        mcpTools = build.cairn.contracts.McpTools(mapOf("m" to listOf("a", "b"))),
                    )
            )
        fun tools(vararg names: String) =
            chosen.copy(
                access =
                    chosen.access.copy(
                        mcpTools = build.cairn.contracts.McpTools(mapOf("m" to names.toList()))
                    )
            )
        assertEquals(emptyList<String>(), agentReductions(chosen, tools("a", "b", "c"), resources))
        assertEquals(
            listOf("outils MCP restreints"),
            agentReductions(chosen, tools("a"), resources),
        )
        val all =
            chosen.copy(
                access = chosen.access.copy(mcpTools = build.cairn.contracts.McpTools(emptyMap()))
            )
        assertEquals(listOf("outils MCP restreints"), agentReductions(all, tools("a"), resources))
        assertEquals(emptyList<String>(), agentReductions(chosen, all, resources))
    }

    @Test
    fun onlyDelegationsThisSaveSuspendsArePreselectedForReapproval() {
        val preview =
            emptyPreview.copy(
                delegations =
                    listOf(
                        newlySuspended,
                        newlySuspended.copy(id = "earlier", alreadySuspended = true),
                        newlySuspended.copy(id = "blocked", blocked = "Accès refusé"),
                        newlySuspended.copy(id = "kept", suspended = false),
                    )
            )
        assertEquals(setOf("new"), preview.preselectedReapprovals())
        assertEquals(
            listOf("new", "earlier", "blocked"),
            preview.suspendedDelegations().map { it.id },
        )
    }

    @Test
    fun restrictingProjectsStartsFromNoneAndIsReviewedAsAReduction() {
        val all = agent.copy(access = agent.access.copy(projects = null))
        // Choosing starts with no project selected, as on the web.
        val draft = AgentDraft(all).withAllProjects(false)
        assertEquals(emptyList<String>(), draft.agent.access.projects)
        assertEquals(listOf(AgentSection.Projects), agentChanges(all, draft))
        val lines = agentReview(all, draft.resolved(), resources, null)
        assertEquals(listOf("Retrait : plus aucun projet."), lines.map { it.text })
        assertFalse(needsReview(lines, null))
        assertEquals(null, draft.withAllProjects(true).agent.access.projects)
    }

    @Test
    fun aReloadMergesSelectionsEntryByEntry() {
        // Untouched: the newer value.
        assertEquals(listOf("b"), mergeList(listOf("a"), listOf("a"), listOf("b")))
        // Both edited: theirs without what I removed, plus what I added.
        assertEquals(
            listOf("c", "d", "e"),
            mergeList(listOf("a", "b"), listOf("b", "e"), listOf("a", "b", "c", "d").minus("b")),
        )
        assertEquals(
            listOf("b", "c", "x"),
            mergeList(listOf("a", "b"), listOf("b", "x"), listOf("a", "b", "c")),
        )
        // All ↔ a choice: whichever side switched, mine first.
        assertEquals(listOf("a"), mergeList(null, listOf("a"), listOf("z")))
        assertNull(mergeList(listOf("a"), null, listOf("a", "b")))
        assertNull(mergeList(listOf("a"), listOf("a", "x"), null))

        val base =
            agent.copy(
                access =
                    agent.access.copy(
                        mcps = listOf("m"),
                        mcpTools = build.cairn.contracts.McpTools(mapOf("m" to listOf("t1"))),
                    ),
                plugins = listOf("prod"),
                exclusiveNodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
            )
        val mine =
            base.copy(
                access =
                    base.access.copy(
                        projects = listOf("2450c72e-6174-56da-b0fc-b06868e8e8e5"),
                        mcpTools = build.cairn.contracts.McpTools(mapOf("m" to listOf("t1", "t2"))),
                    ),
                plugins = listOf("prod", "staging"),
            )
        val theirs =
            base.copy(
                revision = "r2",
                access =
                    base.access.copy(
                        projects =
                            listOf(
                                "2450c72e-6174-56da-b0fc-b06868e8e8e5",
                                "6501040b-e89b-5102-9fa7-24510fb014c8",
                                "p3",
                            )
                    ),
                plugins = listOf("prod", "bot"),
                exclusiveNodes = emptyList(),
            )
        val rebased = rebaseAgent(base, mine, theirs, mcpIds = setOf("m"))
        // I removed p2; they added p3.
        assertEquals(listOf("2450c72e-6174-56da-b0fc-b06868e8e8e5", "p3"), rebased.access.projects)
        assertEquals(listOf("prod", "bot", "staging"), rebased.plugins)
        assertEquals(emptyList<String>(), rebased.exclusiveNodes)
        assertEquals(mapOf("m" to listOf("t1", "t2")), rebased.access.mcpTools.value)
        // Tool choices of a connection deleted meanwhile are dropped.
        assertTrue(rebaseAgent(base, mine, theirs, mcpIds = emptySet()).access.mcpTools.isEmpty())
    }

    @Test
    fun aBackendSwitchOnEitherSideKeepsThatSidesNodesWhole() {
        val base = agent.withExclusive("475328ca-1491-5a74-abfb-fb52c2e04160", true)
        // I switched to native and chose desk; they added mac meanwhile.
        val native =
            base
                .withBackend(native = true)
                .withNodeRun("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503", true)
        val theirs =
            base.copy(
                revision = "r2",
                access =
                    base.access.copy(
                        nodes = base.access.nodes!! + "17ce976c-733b-5e32-9840-7888af8907c0"
                    ),
            )
        val rebased = rebaseAgent(base, native, theirs)
        assertEquals(NATIVE_BACKEND, rebased.access.backend)
        assertEquals(listOf("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"), rebased.access.nodes)
        assertEquals(emptyList<String>(), rebased.exclusiveNodes)

        // They switched; I only added a VM node: their native nodes win, mine is not merged in.
        val mineVm = base.withNodeRun("17ce976c-733b-5e32-9840-7888af8907c0", true)
        val kept = rebaseAgent(base, mineVm, native.copy(revision = "r2"))
        assertEquals(NATIVE_BACKEND, kept.access.backend)
        assertEquals(listOf("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"), kept.access.nodes)
    }

    @Test
    fun reviewsNameTheBackendTheyLeave() {
        val native =
            agent
                .withBackend(native = true)
                .withNodeRun("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503", true)
        assertEquals(
            listOf("exécution native"),
            agentReductions(native, native.withBackend(native = false), resources).filter {
                it == "exécution native"
            },
        )
    }

    @Test
    fun toolChoicesOfDeletedConnectionsAreNeverSent() {
        val tools =
            mapOf("kept" to listOf("a"), "6d71f5d3-a5b5-5940-ae43-02937d4d6b40" to listOf("b"))
        val all =
            agent.copy(
                access =
                    agent.access.copy(mcps = null, mcpTools = build.cairn.contracts.McpTools(tools))
            )
        val sent =
            agentSaveBody(all, mcpIds = setOf("kept"))["settings"]!!
                .jsonObject["access"]!!
                .jsonObject["mcpTools"]!!
        assertEquals(setOf("kept"), sent.jsonObject.keys)
        assertEquals(
            setOf("kept", "6d71f5d3-a5b5-5940-ae43-02937d4d6b40"),
            agentSaveBody(all)["settings"]!!
                .jsonObject["access"]!!
                .jsonObject["mcpTools"]!!
                .jsonObject
                .keys,
        )
    }

    @Test
    fun runPermissionsOnUnusableNodesAreReportedAndNativeSupportsAllNodes() {
        val holder =
            agent.copy(
                access =
                    agent.access.copy(
                        nodes =
                            listOf(
                                "475328ca-1491-5a74-abfb-fb52c2e04160",
                                "aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503",
                                "6d71f5d3-a5b5-5940-ae43-02937d4d6b40",
                            )
                    )
            )
        val unusable = holder.unusableNodes(nodes + desk)
        assertEquals(
            listOf("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503", "6d71f5d3-a5b5-5940-ae43-02937d4d6b40"),
            unusable.map { it.id },
        )
        assertEquals(listOf(true, false), unusable.map { it.otherBackend })
        val issues = agentIssues(holder, resources.copy(nodes = nodes + desk))
        assertTrue(issues.any { "« desk-native » utilise un autre mode d’exécution" in it.text })
        assertTrue(
            issues.any { it.text == "Une machine autorisée n’existe plus ou a été révoquée." }
        )

        val native = agent.withBackend(native = true)
        assertFalse(AgentSection.Nodes in agentErrors(AgentDraft(native)))
        val allNative = native.copy(access = native.access.withAllNodes(true, nodes + desk))
        assertNull(allNative.access.nodes)
        assertFalse(AgentSection.Nodes in agentErrors(AgentDraft(allNative)))
        assertFalse(
            AgentSection.Nodes in
                agentErrors(
                    AgentDraft(native.withNodeRun("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503", true))
                )
        )
    }

    @Test
    fun toolRestrictionsWaitInTheDraftAndOnlyGrantedOnesAreSaved() {
        val restricted =
            agent.copy(
                access =
                    agent.access.copy(
                        mcps = listOf("m"),
                        mcpTools = build.cairn.contracts.McpTools(mapOf("m" to listOf("t"))),
                    )
            )
        // The connection is removed: its restriction stays in the draft but is not saved.
        val removed = restricted.copy(access = restricted.access.copy(mcps = emptyList()))
        assertEquals(
            0,
            agentSaveBody(removed)["settings"]!!
                .jsonObject["access"]!!
                .jsonObject["mcpTools"]!!
                .jsonObject
                .size,
        )
        // Granted again, it comes back restricted: nothing to review, no tool change.
        val again = removed.copy(access = removed.access.copy(mcps = listOf("m")))
        assertEquals(
            listOf("t"),
            agentSaveBody(again)["settings"]!!
                .jsonObject["access"]!!
                .jsonObject["mcpTools"]!!
                .jsonObject["m"]!!
                .jsonArray
                .map { it.jsonPrimitive.content },
        )
        assertTrue(agentChanges(restricted, AgentDraft(again)).isEmpty())
    }

    @Test
    fun automaticPlacementKeepsBothKindsAndOrderedAgentPriorities() {
        val auto =
            agent
                .withBackend("auto")
                .copy(
                    nodePriorities = listOf("475328ca-1491-5a74-abfb-fb52c2e04160", LOCAL_NODE_ID)
                )
        assertEquals(
            listOf(
                LOCAL_NODE_ID,
                "475328ca-1491-5a74-abfb-fb52c2e04160",
                "17ce976c-733b-5e32-9840-7888af8907c0",
                "aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503",
            ),
            auto.nodeChoices(nodes + desk).map { it.id },
        )
        val mine = auto.copy(nodePriorities = auto.nodePriorities.reversed())
        assertTrue(AgentSection.Nodes in agentChanges(auto, AgentDraft(mine)))
        assertEquals(
            mine.nodePriorities,
            rebaseAgent(auto, mine, auto.copy(description = "new")).nodePriorities,
        )
        assertEquals(mine.nodePriorities, agentSettings(mine).nodePriorities)
    }

    @Test
    fun nativeExecutionUsesOnlyNativeNodesAndIsReviewed() {
        val all = nodes + desk
        val reserved = agent.withExclusive("475328ca-1491-5a74-abfb-fb52c2e04160", true)

        // New agents choose automatically; saved fixed-backend profiles stay fixed.
        assertEquals("auto", newAgent().access.backend)
        assertEquals(
            listOf(
                LOCAL_NODE_ID,
                "475328ca-1491-5a74-abfb-fb52c2e04160",
                "17ce976c-733b-5e32-9840-7888af8907c0",
            ),
            reserved.nodeChoices(all).map { it.id },
        )

        // Switching starts again from no node and no exclusive reservation.
        val native = reserved.withBackend(native = true)
        assertEquals(NATIVE_BACKEND, native.access.backend)
        assertEquals(emptyList<String>(), native.access.nodes)
        assertEquals(emptyList<String>(), native.exclusiveNodes)
        assertEquals(
            listOf("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"),
            native.nodeChoices(all).map { it.id },
        )
        assertEquals(native, native.withBackend(native = true))

        val running = native.withNodeRun("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503", true)
        assertEquals("Exécution native · 1 sur 1", nodesSummary(running, all))
        assertEquals(
            listOf(AgentSection.Nodes),
            agentChanges(agent, AgentDraft(running)).distinct(),
        )
        val lines = agentReview(agent, running, resources.copy(nodes = all), null)
        assertEquals(ReviewKind.Power, lines.first().kind)
        assertTrue(lines.first().text.startsWith("Ajout : exécution native sur l’hôte."))
        assertTrue(needsReview(lines, null))

        // Back to a VM: no power added, the native machines are no longer offered.
        val vm = running.withBackend(native = false)
        assertEquals(VM_BACKEND, vm.access.backend)
        assertEquals(emptyList<String>(), vm.access.nodes)
        assertTrue(agentReview(running, vm, resources, null).none { it.kind == ReviewKind.Power })

        // A reload keeps a backend switch made on top of the newer version.
        assertEquals(
            NATIVE_BACKEND,
            rebaseAgent(agent, running, agent.copy(revision = "r2")).access.backend,
        )
    }

    @Test
    fun rebasingPriorityOrderNeverRestoresRevokedPreferences() {
        for (wildcard in listOf(false, true)) {
            val base =
                agent.copy(
                    access =
                        agent.access.copy(
                            nodes =
                                if (wildcard) null
                                else
                                    listOf(
                                        "475328ca-1491-5a74-abfb-fb52c2e04160",
                                        "17ce976c-733b-5e32-9840-7888af8907c0",
                                    )
                        ),
                    nodePriorities =
                        listOf(
                            "475328ca-1491-5a74-abfb-fb52c2e04160",
                            "17ce976c-733b-5e32-9840-7888af8907c0",
                        ),
                )
            val mine =
                base.copy(
                    nodePriorities =
                        listOf(
                            "17ce976c-733b-5e32-9840-7888af8907c0",
                            "475328ca-1491-5a74-abfb-fb52c2e04160",
                        )
                )
            val theirs =
                base.copy(
                    access =
                        base.access.copy(
                            nodes =
                                if (wildcard) null
                                else listOf("17ce976c-733b-5e32-9840-7888af8907c0")
                        ),
                    nodePriorities = listOf("17ce976c-733b-5e32-9840-7888af8907c0"),
                )
            assertEquals(
                listOf("17ce976c-733b-5e32-9840-7888af8907c0"),
                rebaseAgent(base, mine, theirs).nodePriorities,
            )
            val switched = theirs.copy(access = theirs.access.copy(backend = NATIVE_BACKEND))
            assertEquals(
                listOf("17ce976c-733b-5e32-9840-7888af8907c0"),
                rebaseAgent(base, mine, switched).nodePriorities,
            )
        }
    }

    @Test
    fun explicitNodeSelectionsDropExcludedAdministratorPriorities() {
        val administrator =
            desk.copy(
                name = desk.id,
                nativeModeRequest = NativeModeRequest(mode = "administrator", generation = "g"),
            )
        val auto =
            agent
                .withBackend("auto")
                .copy(
                    access = agent.access.copy(backend = "auto", nodes = null),
                    nodePriorities =
                        listOf(
                            "aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503",
                            "475328ca-1491-5a74-abfb-fb52c2e04160",
                        ),
                )
        val next = auto.withAllNodes(false, nodes + administrator)
        assertFalse("aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503" in next.access.nodes.orEmpty())
        assertEquals(listOf("475328ca-1491-5a74-abfb-fb52c2e04160"), next.nodePriorities)
    }

    @Test
    fun switchingToAutomaticRetainsConcurrentPriorityRemovals() {
        for (backend in listOf(VM_BACKEND, NATIVE_BACKEND)) {
            val base =
                agent.copy(
                    access = agent.access.copy(backend = backend, nodes = null),
                    nodePriorities = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
                )
            val mine = base.withBackend("auto")
            val theirs = base.copy(nodePriorities = emptyList())
            val rebased = rebaseAgent(base, mine, theirs)
            assertEquals("auto", rebased.access.backend)
            assertNull(rebased.access.nodes)
            assertTrue(rebased.nodePriorities.isEmpty())
        }
    }

    @Test
    fun automaticBackendMergesCompatibleExecutionAndExclusiveGrants() {
        for (ownSwitch in listOf(false, true)) {
            val base =
                agent.copy(
                    access =
                        agent.access.copy(
                            backend = VM_BACKEND,
                            nodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160", "removed"),
                        ),
                    exclusiveNodes = listOf("removed"),
                    nodePriorities = listOf("removed"),
                )
            val mine =
                base.copy(
                    access =
                        base.access.copy(
                            backend = if (ownSwitch) "auto" else VM_BACKEND,
                            nodes =
                                listOf("475328ca-1491-5a74-abfb-fb52c2e04160", "removed", "added"),
                        )
                )
            val theirs =
                base.copy(
                    access =
                        base.access.copy(
                            backend = if (ownSwitch) VM_BACKEND else "auto",
                            nodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
                        ),
                    exclusiveNodes = emptyList(),
                    nodePriorities = emptyList(),
                )
            val rebased = rebaseAgent(base, mine, theirs)
            assertEquals("auto", rebased.access.backend)
            assertEquals(
                listOf("475328ca-1491-5a74-abfb-fb52c2e04160", "added"),
                rebased.access.nodes,
            )
            assertTrue(rebased.exclusiveNodes.isEmpty())
            assertTrue(rebased.nodePriorities.isEmpty())
        }
    }

    @Test
    fun toolChoicesOfConnectionsNoLongerGrantedAreDropped() {
        val tools = mapOf("a" to listOf("x"), "b" to listOf("y"))
        val all = agent.access.copy(mcps = null, mcpTools = build.cairn.contracts.McpTools(tools))
        assertEquals(tools, all.withGrantedTools().mcpTools.value)
        val chosen = all.copy(mcps = listOf("a"))
        assertEquals(mapOf("a" to listOf("x")), chosen.withGrantedTools().mcpTools.value)

        val body = agentSaveBody(agent.copy(access = all.copy(mcps = emptyList())))
        assertEquals(
            0,
            body["settings"]!!.jsonObject["access"]!!.jsonObject["mcpTools"]!!.jsonObject.size,
        )
    }

    @Test
    fun aMissingSkillIsReportedOnceSkillsHaveLoadedEvenWhenNoneExist() {
        val holder = agent.copy(access = agent.access.copy(skills = listOf("global/gone")))
        val none = resources.copy(skills = emptyList())
        assertEquals(
            listOf("La skill « gone » n’existe plus."),
            agentIssues(holder, none).map { it.text },
        )
        assertTrue(agentIssues(holder, none.copy(skillsLoaded = false)).isEmpty())
    }

    @Test
    fun reviewNamesNewToolChoicesAndOtherwiseInterruptedWork() {
        // Tools chosen on a connection granted in the same edit are not a restriction.
        val limited = agent.copy(access = agent.access.copy(mcps = listOf("a")))
        val added =
            limited.copy(
                access =
                    limited.access.copy(
                        mcps = listOf("a", "b"),
                        mcpTools = build.cairn.contracts.McpTools(mapOf("b" to listOf())),
                    )
            )
        assertEquals(emptyList<String>(), agentReductions(limited, added, resources))
        val narrowed =
            limited.copy(
                access =
                    limited.access.copy(
                        mcpTools = build.cairn.contracts.McpTools(mapOf("a" to listOf("x")))
                    )
            )
        assertEquals(listOf("outils MCP restreints"), agentReductions(limited, narrowed, resources))

        // Work the server says stops is reported even when nothing listed is removed.
        val runs =
            AgentPreview(
                delegations = emptyList(),
                runs = AgentPreviewRuns(queued = 2, running = 1),
            )
        val renamed = agent.copy(name = "Renamed")
        val line = agentReview(agent, renamed, resources, runs).single()
        assertEquals(ReviewKind.Reduction, line.kind)
        assertEquals(
            "Accès modifié. 2 exécutions en file et 1 conversation en cours ne pourront pas continuer avec les anciens accès.",
            line.text,
        )
        assertTrue(needsReview(listOf(line), runs))
    }

    @Test
    fun nodesAreNeverRestrictedWithoutTheMachineList() {
        val everywhere = agent.access.copy(nodes = null)
        assertEquals(everywhere, everywhere.withAllNodes(false, emptyList()))
    }

    @Test
    fun nodeGrantsOnlyAddAndPropagateFailures() = runBlocking {
        val sent = mutableListOf<JsonObject>()
        grantNodeAgents(
            listOf("d3153f9f-724b-59c3-9614-ab78f231c4d3", "d3153f9f-724b-59c3-9614-ab78f231c4d3"),
            setOf("824f3da3-b37b-5713-9c61-06e3f54a7ff8"),
        ) {
            sent += it
        }
        assertEquals(1, sent.size)
        assertEquals(
            listOf("d3153f9f-724b-59c3-9614-ab78f231c4d3"),
            sent.single()["agentIds"]!!.jsonArray.map { it.jsonPrimitive.content },
        )
        assertEquals(true, sent.single()["add"]!!.jsonPrimitive.content.toBoolean())

        // Other failures, including another 400, are reported without replacing the list.
        for (error in
            listOf(
                ApiException(500, "Erreur"),
                ApiException(400, "Invalid agent id."),
                ApiException(400, "Invalid node request."),
            )) {
            sent.clear()
            val failed = runCatching {
                grantNodeAgents(
                    listOf("d3153f9f-724b-59c3-9614-ab78f231c4d3"),
                    setOf("824f3da3-b37b-5713-9c61-06e3f54a7ff8"),
                ) { body ->
                    sent += body
                    throw error
                }
            }
            assertEquals(error, failed.exceptionOrNull())
            assertEquals(1, sent.size)
        }

        // Nothing new chosen: no request at all.
        sent.clear()
        grantNodeAgents(
            listOf("824f3da3-b37b-5713-9c61-06e3f54a7ff8"),
            setOf("824f3da3-b37b-5713-9c61-06e3f54a7ff8"),
        ) {
            sent += it
        }
        grantNodeAgents(emptyList(), setOf("824f3da3-b37b-5713-9c61-06e3f54a7ff8")) { sent += it }
        assertTrue(sent.isEmpty())
    }

    @Test
    fun structuredGrantLinesKeepTheReviewRules() {
        val grant =
            ReviewLine(
                ReviewKind.Access,
                "Grant UI · Support : Aucun accès → 1 contribution",
                title = "Grant UI · Support",
                change = "Aucun accès → 1 contribution",
                details = listOf("Read messages (Outil) : toutes les ressources"),
            )
        val revocation =
            ReviewLine(
                ReviewKind.Reduction,
                "Grant UI · Support : Accès complet → Aucun accès",
                requiresReview = true,
                title = "Grant UI · Support",
                change = "Accès complet → Aucun accès",
            )
        val plain = ReviewLine(ReviewKind.Reduction, "Retrait : projet « SheetOM ».")

        assertTrue(needsReview(listOf(grant), null))
        assertTrue(needsReview(listOf(revocation), null))
        assertFalse(needsReview(listOf(plain), null))
        assertNull(plain.title)
        assertNull(plain.change)
        assertTrue(plain.details.isEmpty())
        assertEquals(
            ReviewLine(
                ReviewKind.Audience,
                "Ces nouveaux droits s’appliquent à : owner@example.com. Règles de hook pouvant utiliser cet agent : aucune configurée.",
            ),
            audienceReviewLine(AgentReviewAudience(listOf("owner@example.com"))),
        )
    }

    @Test
    fun reviewDoesNotOpenForAnEarlierSuspensionAlone() {
        val bot = newlySuspended.copy(id = "bot")
        val earlier = emptyPreview.copy(delegations = listOf(bot.copy(alreadySuspended = true)))
        assertFalse(needsReview(emptyList(), earlier))

        val now = emptyPreview.copy(delegations = listOf(bot))
        assertTrue(needsReview(emptyList(), now))
    }

    @Test
    fun reorderedToolChoicesAreNotAChange() {
        val chosen =
            agent.copy(
                access =
                    agent.access.copy(
                        mcpTools = build.cairn.contracts.McpTools(mapOf("m" to listOf("a", "b")))
                    )
            )
        val reordered =
            AgentDraft(
                chosen.copy(
                    access =
                        chosen.access.copy(
                            mcpTools =
                                build.cairn.contracts.McpTools(mapOf("m" to listOf("b", "a")))
                        )
                )
            )
        assertTrue(agentChanges(chosen, reordered).isEmpty())
        val narrowed =
            AgentDraft(
                chosen.copy(
                    access =
                        chosen.access.copy(
                            mcpTools = build.cairn.contracts.McpTools(mapOf("m" to listOf("a")))
                        )
                )
            )
        assertEquals(listOf(AgentSection.Mcp), agentChanges(chosen, narrowed))
    }

    @Test
    fun issuesFlagMissingProjectsAndDisabledConnectionsGrantedThroughAll() {
        val mcps =
            listOf(
                Mcp(
                    signedIn = false,
                    id = "on",
                    name = "Linear",
                    checkedAt = null,
                    enabledTools = null,
                    enabled = true,
                ),
                Mcp(
                    signedIn = false,
                    id = "off",
                    name = "Sentry",
                    checkedAt = null,
                    enabledTools = null,
                    enabled = false,
                ),
            )
        val gone =
            agent.copy(
                access =
                    agent.access.copy(
                        projects =
                            listOf(
                                "2450c72e-6174-56da-b0fc-b06868e8e8e5",
                                "6d71f5d3-a5b5-5940-ae43-02937d4d6b40",
                            ),
                        mcps = null,
                    )
            )
        val issues = agentIssues(gone, resources.copy(mcps = mcps))
        assertEquals(listOf(AgentSection.Projects, AgentSection.Mcp), issues.map { it.section })
        assertEquals("Un projet sélectionné n’existe plus.", issues[0].text)
        assertTrue("« Sentry » est désactivée" in issues[1].text)

        // The main agent always has every project and connection: nothing to check there.
        assertTrue(
            agentIssues(gone.copy(id = MAIN_AGENT_ID), resources.copy(mcps = mcps)).isEmpty()
        )
        // A connection the agent does not hold is not its problem.
        val limited = gone.copy(access = gone.access.copy(projects = null, mcps = listOf("on")))
        assertTrue(agentIssues(limited, resources.copy(mcps = mcps)).isEmpty())
    }

    @Test
    fun issuesFlagDisabledAccountsAndMissingSkills() {
        val withGrants =
            agent.copy(
                access = agent.access.copy(skills = listOf("global/gone")),
                plugins = listOf("staging"),
            )
        val issues =
            agentIssues(
                withGrants,
                resources.copy(skills = listOf(Skill(name = "review", scope = "global"))),
            )
        assertEquals(listOf(AgentSection.Skills, AgentSection.Plugins), issues.map { it.section })
        assertEquals("2 points à vérifier", issuesLabel(issues.size))
    }

    @Test
    fun reloadKeepsMyEditsOnTopOfTheNewestVersion() {
        val mine = agent.copy(name = "Mine", plugins = listOf("prod"))
        val theirs =
            agent.copy(
                description = "Theirs",
                revision = "r2",
                access = agent.access.copy(sandbox = "read-only"),
                exclusiveNodes = listOf("475328ca-1491-5a74-abfb-fb52c2e04160"),
            )
        val rebased = rebaseAgent(agent, mine, theirs)
        assertEquals("Mine", rebased.name)
        assertEquals("Theirs", rebased.description)
        assertEquals("read-only", rebased.access.sandbox)
        assertEquals(listOf("prod"), rebased.plugins)
        assertEquals(listOf("475328ca-1491-5a74-abfb-fb52c2e04160"), rebased.exclusiveNodes)
        assertEquals("r2", rebased.revision)
    }

    @Test
    fun reloadTakesTheNewerTimeLimitUnlessIEditedIt() {
        val base = agent.copy(timeoutMinutes = 30)
        val theirs = base.copy(timeoutMinutes = 90, revision = "r2")

        // Untouched limit: the newer value replaces the field, so saving does not restore 30.
        val untouched = AgentDraft(base.copy(name = "Mine")).rebased(base, theirs)
        assertEquals("90", untouched.timeout)
        assertEquals(90, untouched.resolved().timeoutMinutes)
        assertEquals("Mine", untouched.agent.name)
        assertEquals(
            listOf(AgentSection.Identity),
            agentChanges(theirs, untouched),
        )

        // Edited limit: my value is kept on top of the newer version.
        val edited = AgentDraft(base, timeout = "45").rebased(base, theirs)
        assertEquals("45", edited.timeout)
        assertEquals(45, edited.resolved().timeoutMinutes)
    }

    @Test
    fun heldGrantsOnUngrantablePackagesAreShownAndReported() {
        val ungrantable =
            catalog.copy(
                packages =
                    catalog.packages +
                        listOf(
                            // Uploaded, never approved: no version runs.
                            PluginEntry(
                                id = "vault",
                                status = "needs_approval",
                                manifest =
                                    PluginManifest(
                                        id = "vault",
                                        name = "Vault",
                                        agentAccess = PluginAgentAccess(description = "Lecture"),
                                        version = "1.0.0",
                                        apiVersion = 2,
                                        capabilities = emptyList(),
                                    ),
                                builtin = false,
                                active = null,
                                setup = null,
                                versions = emptyList(),
                            ),
                            PluginEntry(
                                id = "broken",
                                status = "invalid",
                                builtin = false,
                                active = null,
                                manifest = null,
                                setup = null,
                                versions = emptyList(),
                            ),
                        ),
                connections =
                    catalog.connections +
                        listOf(
                            PluginConnection(
                                id = "v1",
                                pluginId = "vault",
                                name = "Coffre",
                                settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                                status = PluginStatus(),
                                usage = PluginUsage(),
                                enabled = true,
                            ),
                            PluginConnection(
                                id = "b1",
                                pluginId = "broken",
                                name = "Cassé",
                                settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                                status = PluginStatus(),
                                usage = PluginUsage(),
                                enabled = true,
                            ),
                        ),
            )
        // The Discord package gives agents nothing; the others no longer run.
        val holder = agent.copy(plugins = listOf("prod", "bot", "v1", "b1"))
        assertEquals(
            listOf("bot", "v1", "b1"),
            ungrantable.unavailableGrants(holder.plugins).map { it.id },
        )
        assertEquals(listOf("onepassword"), ungrantable.agentGrantable().map { it.first.id })
        val issues = agentIssues(holder, resources.copy(catalog = ungrantable))
        assertEquals(3, issues.size)
        assertTrue(issues.all { it.section == AgentSection.Plugins })
        assertTrue(issues.any { "« Coffre » n’est plus disponible" in it.text })
        assertEquals("3 points à vérifier", issuesLabel(issues.size))

        // An instance it does not hold is not reported.
        assertTrue(ungrantable.unavailableGrants(listOf("prod")).isEmpty())
    }

    @Test
    fun aSavedProfileIsNotSentAgainButLaterEditsAre() {
        val draft = AgentDraft(agent).copy(agent = agent.copy(name = "Releases"))
        val saved = draft.resolved().copy(revision = "r2")

        // Only its reload failed: saving again sends nothing new, from the new revision.
        val retry = AgentDraft(saved)
        assertFalse(profileChanged(saved, retry.resolved()))
        assertFalse(profileChanged(saved.copy(createdAt = 100), retry.resolved()))
        assertTrue(agentChanges(saved, retry).isEmpty())
        assertEquals("r2", agentSaveBody(retry.resolved())["revision"]!!.jsonPrimitive.content)

        // Any edit made afterwards is a profile change again.
        val edited = retry.agent.copy(description = "Later")
        assertTrue(profileChanged(saved, edited))
    }

    @Test
    fun aNewAgentStartsWithoutAccessWhileExistingAgentsKeepServerDefaults() {
        val created = newAgent()
        val access = agentSaveBody(created)["settings"]!!.jsonObject["access"]!!.jsonObject
        assertEquals(0, access["projects"]!!.jsonArray.size)
        assertEquals(0, access["skills"]!!.jsonArray.size)
        assertEquals(0, access["mcps"]!!.jsonArray.size)
        assertEquals(0, access["mcpTools"]!!.jsonObject.size)
        val body = agentSaveBody(created)
        assertEquals("", body["settings"]!!.jsonObject["reasoning"]!!.jsonPrimitive.content)
        assertEquals("", body["settings"]!!.jsonObject["speed"]!!.jsonPrimitive.content)
        assertEquals(
            "priority",
            agentSaveBody(created.copy(speed = "priority"))["settings"]!!
                .jsonObject["speed"]!!
                .jsonPrimitive
                .content,
        )
        assertEquals(0, body["settings"]!!.jsonObject["exclusiveNodes"]!!.jsonArray.size)
        assertEquals(0, body["settings"]!!.jsonObject["plugins"]!!.jsonArray.size)
        assertEquals(LOCAL_NODE_ID, access["nodes"]!!.jsonArray.single().jsonPrimitive.content)
        // GitHub is a plugin instance granted like any other: no access field of its own.
        assertFalse("github" in access)
        assertFalse(access["installation"]!!.jsonPrimitive.content.toBoolean())
        assertEquals("yolo", access["sandbox"]!!.jsonPrimitive.content)
    }

    @Test
    fun wildcardConversionKeepsUnreviewedAdministratorNodesOutAndExplicitAccessRequiresReview() {
        val administrator =
            gpu.copy(
                capabilities = gpu.capabilities.copy(backend = NATIVE_BACKEND),
                nativeModeRequest =
                    NativeModeRequest(
                        mode = "administrator",
                        generation = "generation",
                    ),
            )
        val native = agent.copy(access = agent.access.copy(backend = NATIVE_BACKEND, nodes = null))
        assertEquals(
            emptyList<String>(),
            native.access.withAllNodes(false, listOf(administrator), agent.id).nodes,
        )
        val edited = native.copy(access = native.access.copy(nodes = listOf(administrator.id)))
        val current = resources.copy(nodes = listOf(administrator))
        val lines = agentReview(native, edited, current, null)
        assertTrue(lines.any { it.kind == ReviewKind.Power && "sudo sans mot de passe" in it.text })
        assertEquals(listOf(administrator.id), edited.nativeReviewNodes(current))
        assertTrue(needsReview(lines, null))
        val body = agentSaveBody(edited, nativeNodeReviews = edited.nativeReviewNodes(current))
        assertEquals(
            administrator.id,
            body["review"]!!
                .jsonObject["nativeNodeReviews"]!!
                .jsonArray
                .single()
                .jsonPrimitive
                .content,
        )
        val reviewed = administrator.copy(nativeReviewedAgents = listOf(agent.id))
        assertEquals(
            listOf(administrator.id),
            native.access.withAllNodes(false, listOf(reviewed), agent.id).nodes,
        )
        assertTrue(edited.nativeReviewNodes(resources.copy(nodes = listOf(reviewed))).isEmpty())
    }
}
