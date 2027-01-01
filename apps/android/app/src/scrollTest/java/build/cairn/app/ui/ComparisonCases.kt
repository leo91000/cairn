package build.cairn.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.data.*
import build.cairn.contracts.ComparisonCandidate
import build.cairn.contracts.ComparisonResult
import build.cairn.contracts.ListAgentsOutput
import build.cairn.contracts.ListProjectsOutput
import build.cairn.contracts.ModelComparison
import build.cairn.contracts.PreviewModelComparisonInput
import build.cairn.contracts.StartModelComparisonInput
import java.util.UUID
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

private const val PROJECT = "51000000-0000-4000-8000-000000000001"
private const val PARENT = "51000000-0000-4000-8000-000000000002"
private const val LEFT = "51000000-0000-4000-8000-000000000003"
private const val RIGHT = "51000000-0000-4000-8000-000000000004"

abstract class ComparisonCases {
    @get:Rule val compose = createComposeRule()

    private val base = "1".repeat(40)
    private val first =
        ComparisonResult(
            chatId = LEFT,
            requested = ComparisonCandidate("alpha", "codex"),
            observedProvider = "codex",
            observedModel = "alpha2",
            observedSelection = "alpha2",
            observedSpeed = "standard",
            humanInput = true,
            state = "complete",
            tests = listOf("passed", "failed"),
            changedTests = true,
            files = listOf("first.kt", "common.kt"),
            added = 3,
            removed = 2,
            report = "Résultat A",
            intervened = true,
            canRetry = false,
            canChoose = true,
        )
    private val second =
        first.copy(
            chatId = RIGHT,
            requested = ComparisonCandidate("beta", "claude"),
            observedProvider = "claude",
            observedModel = "beta",
            observedSelection = "beta",
            observedSpeed = null,
            humanInput = false,
            state = "failed",
            error = "Exécution interrompue",
            report = null,
            intervened = false,
            changedTests = null,
            tests = emptyList(),
            files = emptyList(),
            added = null,
            removed = null,
            canRetry = true,
            canChoose = false,
        )
    private val comparison =
        ModelComparison(
            chatId = PARENT,
            task = "Réparer le tri ⟦masqué 1⟧",
            revision = base,
            branch = "main",
            tests = listOf("test-a [secret retiré]", "test-b"),
            maxConcurrentTasks = 1,
            stopped = false,
            candidates = listOf(first, second),
        )

    @Test
    fun lostLaunchResponseReusesThePinnedRequestAndChoiceOpensTheWorkingCopy() {
        val agent =
            mainAgentFixture("Agent").let {
                // The disconnected alias uses provider defaults, without a catalog effort.
                it.copy(model = "alpha", reasoning = "", access = it.access.copy(delegation = true))
            }
        val project =
            Project(
                id = PROJECT,
                name = "Projet",
                origin = "",
                path = "",
                source = null,
                createdAt = 0,
                revision = "",
            )
        val parent =
            Chat(
                id = PARENT,
                title = "Comparaison",
                agentId = agent.id,
                projectId = project.id,
                isComparison = true,
            )
        val trial =
            Chat(id = RIGHT, agentId = agent.id, projectId = PROJECT, isComparisonTrial = true)
        val chosen = trial.copy(id = LEFT, isComparisonTrial = null)
        val previews = CopyOnWriteArrayList<PreviewModelComparisonInput>()
        val launches = CopyOnWriteArrayList<StartModelComparisonInput>()
        val actions = CopyOnWriteArrayList<JsonObject>()
        val opened = AtomicReference<String>()
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path =
                            request.requestUrl!!
                                .encodedPath
                                .removePrefix("/api/installations/fixture/api")
                        val body =
                            when (path) {
                                "/api/account/session" -> beaconAccountFixture()
                                "/api/installations" -> beaconInstallationsFixture()
                                "/overview" -> installationOverviewFixture()
                                "/agents" ->
                                    wireJson.encodeToString(ListAgentsOutput(listOf(agent)))
                                "/projects" ->
                                    wireJson.encodeToString(ListProjectsOutput(listOf(project)))
                                "/chats/$PARENT" -> wireJson.encodeToString(parent)
                                "/chats/$RIGHT" -> wireJson.encodeToString(trial)
                                "/chats/$LEFT" -> wireJson.encodeToString(chosen)
                                "/chats/$RIGHT/stream" ->
                                    return stateBatchResponse(LiveState(chat = trial))
                                "/chats/$LEFT/stream" ->
                                    return stateBatchResponse(LiveState(chat = chosen))
                                // A disconnected catalog cannot invalidate a configured model.
                                "/codex/models" -> """{"connected":false}"""
                                "/claude/models" ->
                                    """{"connected":true,"models":[{"model":"beta","isDefault":true,"defaultReasoningEffort":"high","supportedReasoningEfforts":[]}]}"""
                                "/opencode/models",
                                "/antigravity/models" -> """{"connected":false}"""
                                "/chats/comparison/preview" -> {
                                    previews +=
                                        wireJson.decodeFromString<PreviewModelComparisonInput>(
                                            request.body.readUtf8()
                                        )
                                    """{"branch":"main","revision":"$base"}"""
                                }
                                "/chats/comparison" -> {
                                    launches +=
                                        wireJson.decodeFromString<StartModelComparisonInput>(
                                            request.body.readUtf8()
                                        )
                                    if (launches.size == 3)
                                        return MockResponse()
                                            .setResponseCode(410)
                                            .setBody("""{"error":"Comparaison supprimée"}""")
                                    if (launches.size <= 2)
                                        return MockResponse()
                                            .setResponseCode(503)
                                            .setBody("""{"error":"Réponse interrompue"}""")
                                    wireJson.encodeToString(comparison)
                                }
                                "/chats/$PARENT/comparison" -> {
                                    if (request.method == "POST") {
                                        actions +=
                                            wireJson
                                                .parseToJsonElement(request.body.readUtf8())
                                                .jsonObject
                                        // The first retry was accepted and immediately failed
                                        // again.
                                        if (actions.size == 1)
                                            return MockResponse()
                                                .setSocketPolicy(
                                                    SocketPolicy.DISCONNECT_AFTER_REQUEST
                                                )
                                    }
                                    val retried =
                                        second.copy(
                                            state = "blocked",
                                            error = null,
                                            report = "Résultat B",
                                            changedTests = false,
                                            tests = listOf("skipped", "passed"),
                                            files = listOf("common.kt"),
                                            added = 5,
                                            removed = 2,
                                            canRetry = false,
                                            canChoose = true,
                                        )
                                    wireJson.encodeToString(
                                        comparison.copy(
                                            selectedId = LEFT.takeIf { actions.size == 4 },
                                            candidates =
                                                if (actions.size < 3) comparison.candidates
                                                else listOf(first, retried),
                                        )
                                    )
                                }
                                "/chats/$PARENT/stream" ->
                                    return stateBatchResponse(LiveState(chat = parent))
                                "/chats/stream" ->
                                    return stateBatchResponse(LiveState(chats = emptyList()))
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            }
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
                    }
                }
            server.start()
            var vm = noOpVaultViewModel()
            val store = ViewModelStore().apply { put("comparison", vm) }
            var policy by mutableStateOf(agent.access)
            var timeout by mutableIntStateOf(15)
            var chatId by mutableStateOf<String?>(null)
            var mounted by mutableStateOf(true)
            var connected by mutableStateOf(false)
            compose.setContent {
                if (mounted) {
                    val state by vm.state.collectAsStateWithLifecycle()
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready && !it.busy }
                        vm.connect(server.url("/").toString())
                        connected = true
                    }
                    if (connected)
                        CairnTheme {
                            Box(Modifier.safeDrawingPadding()) {
                                ChatScreen(
                                    vm,
                                    state.copy(
                                        agents =
                                            state.agents.map {
                                                it.copy(access = policy, timeoutMinutes = timeout)
                                            }
                                    ),
                                    chatId,
                                    initialProject = PROJECT,
                                    openChat = {
                                        if (it == PARENT) chatId = it else opened.set(it)
                                    },
                                )
                            }
                        }
                }
            }
            try {
                fun await(matcher: SemanticsMatcher) {
                    compose.waitUntil(20_000) {
                        compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
                    }
                }
                // Reopen the current destination with neither the old composition nor its drafts.
                fun recreate() {
                    compose.runOnIdle { mounted = false }
                    compose.waitForIdle()
                    compose.runOnIdle {
                        store.clear()
                        vm = noOpVaultViewModel()
                        store.put("comparison", vm)
                        connected = false
                        mounted = true
                    }
                }

                fun prepareLaunch() {
                    await(hasSetTextAction() and isEnabled())
                    val field = compose.onNode(hasSetTextAction())
                    val emptyHeight =
                        compose
                            .onNodeWithTag("conversation-composer")
                            .getUnclippedBoundsInRoot()
                            .let { it.bottom - it.top }
                    field.performTextInput("Réparer le tri")
                    await(hasTestTag("compare-models"))
                    compose.onNodeWithTag("compare-models").assertIsDisplayed()
                    compose
                        .onNodeWithTag("conversation-composer")
                        .assertHeightIsEqualTo(emptyHeight)
                    compose.screenshot("comparison-composer", settle = true) {
                        onNodeWithTag("conversation-composer")
                    }
                    field.performTextInput(" ghp_0123456789abcdefghij")
                    compose.onNodeWithTag("secret-review").performClick()
                    compose
                        .onNodeWithText("Ce n’est pas un secret · Inclure")
                        .performScrollTo()
                        .performClick()
                    compose.onNodeWithText("Fermer").performClick()
                    await(hasTestTag("compare-models"))
                    compose
                        .onNodeWithTag("compare-models")
                        .assertContentDescriptionEquals("Comparer des modèles")
                        .performClick()
                    await(hasTestTag("comparison-tests"))
                    compose.onNode(hasText(comparison.task) and !hasSetTextAction()).assertExists()
                    compose
                        .onNodeWithText("restent masqués pour les deux modèles", substring = true)
                        .assertExists()
                    compose.onNodeWithText("Candidat A · compte déconnecté").assertExists()
                    compose
                        .onNodeWithTag("comparison-tests")
                        .performScrollTo()
                        .performTextInput("test-a Bearer SyntheticFixture000\ntest-b")
                    compose
                        .onNodeWithTag("comparison-tests")
                        .assertTextContains(comparison.tests.joinToString("\n"))
                    await(hasTestTag("comparison-preview") and isEnabled())
                    compose.onNodeWithTag("comparison-preview").performScrollTo().performClick()
                    await(hasTestTag("comparison-start") and isEnabled())
                    compose.onNodeWithText("main · $base").assertExists()
                }

                prepareLaunch()
                compose.onNodeWithText("Une tâche à la fois · 15 min par tâche").assertExists()
                compose.runOnIdle { timeout = 0 }
                compose.onNodeWithText("Une tâche à la fois · Sans limite de temps").assertExists()
                compose.onNodeWithTag("comparison-start").performScrollTo().performClick()
                await(hasText("Réessayer la même demande") and isEnabled())
                compose.onNodeWithTag("comparison-start").performScrollTo().performClick()
                await(hasText("Réessayer la même demande") and isEnabled())
                recreate()
                prepareLaunch()
                compose.onNodeWithTag("comparison-start").performScrollTo().performClick()
                await(hasTestTag("comparison-preview") and isEnabled())
                assertEquals(3, launches.size)
                compose.onNodeWithTag("comparison-preview").performScrollTo().performClick()
                await(hasTestTag("comparison-start") and isEnabled())
                compose.onNodeWithTag("comparison-start").performScrollTo().performClick()
                await(hasTestTag("comparison-choose-A") and isEnabled())
                assertEquals(4, launches.size)
                assertNotEquals(launches[2].requestId, launches[3].requestId)
                assertEquals(launches[2], launches[3].copy(requestId = launches[2].requestId))
                assertEquals(launches[0], launches[1])
                assertEquals(launches[0], launches[2])
                assertEquals(base, launches.first().revision)
                val expectedCandidates =
                    listOf(
                        ComparisonCandidate("alpha", "codex", speed = "standard"),
                        ComparisonCandidate("beta", "claude"),
                    )
                assertTrue(previews.isNotEmpty())
                previews.forEach { assertEquals(expectedCandidates, it.candidates) }
                assertEquals(expectedCandidates, launches.first().candidates)
                assertEquals(comparison.tests, launches.first().tests)
                assertEquals(comparison.task, launches.first().task)
                compose.onNodeWithText("Le choix est définitif.", substring = true).assertExists()
                compose.onNodeWithText("Dispositif de test modifié").assertExists()
                compose
                    .onNodeWithText("Modifications du dispositif de test inconnues")
                    .assertExists()
                compose.onNodeWithText("Modifications de fichiers inconnues").assertExists()
                compose.onNodeWithText("Aucune intervention enregistrée").assertExists()
                compose.onNodeWithText("Intervention humaine").assertExists()
                compose.onNodeWithText("Différent de la demande").assertExists()
                compose.onNodeWithText("Vitesse Codex · Standard").assertExists()
                compose.onNodeWithText("Fichiers propres à A").assertDoesNotExist()
                compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
                compose.onNodeWithContentDescription("Fermer le panneau").assertExists()
                compose.onNodeWithText("Partager").assertDoesNotExist()
                compose.onNodeWithText("Sessions Live").assertDoesNotExist()
                compose.onNodeWithText("Forker").assertDoesNotExist()
                compose.onNodeWithContentDescription("Fermer le panneau").performClick()

                for (restricted in
                    listOf(
                        agent.access.copy(delegation = false),
                        agent.access.copy(projects = emptyList()),
                    )) {
                    compose.runOnIdle { policy = restricted }
                    compose.onNodeWithText("Relancer B").assertIsNotEnabled()
                    compose.onNodeWithTag("comparison-choose-A").assertIsNotEnabled()
                }
                compose.runOnIdle { policy = agent.access }
                compose
                    .onNodeWithText("Relancer B")
                    .assertIsEnabled()
                    .performScrollTo()
                    .performClick()
                await(hasText("Réessayer la relance de B") and isEnabled())
                recreate()
                await(hasText("Réessayer la relance de B") and isEnabled())
                compose.onNodeWithText("Réessayer la relance de B").performScrollTo().performClick()
                await(hasText("Relancer B") and isEnabled())
                assertEquals(2, actions.size)
                assertEquals(actions[0], actions[1])
                compose.onNodeWithText("Relancer B").performScrollTo().performClick()
                await(hasText("Fichiers communs"))
                assertNotEquals(actions[1]["requestId"], actions[2]["requestId"])
                compose.onNodeWithText("B · Bloqué").assertExists()
                compose.onNodeWithText("Résultat B").assertExists()
                compose.onNodeWithText("Dispositif de test inchangé").assertExists()
                compose
                    .onNodeWithText("Modifications du dispositif de test inconnues")
                    .assertDoesNotExist()
                compose.onNodeWithText("1 fichier · +5 / −2").assertExists()
                compose.onNodeWithText("common.kt").assertExists()
                compose.onNodeWithText("Fichiers propres à B").assertExists()
                compose.onNodeWithText("Aucun").assertExists()
                compose.onNodeWithText("A · Réussi     B · Non exécuté").assertExists()
                assertEquals("retry", actions.first().getValue("action").jsonPrimitive.content)
                assertEquals(RIGHT, actions.first().getValue("candidateId").jsonPrimitive.content)
                val requestId = actions.first().getValue("requestId").jsonPrimitive.content
                assertEquals(4, UUID.fromString(requestId).version())

                compose.onNodeWithText("Ouvrir B").performScrollTo().performClick()
                assertEquals(RIGHT, opened.get())
                compose.runOnIdle { chatId = opened.getAndSet(null) }
                await(hasSetTextAction() and isEnabled())
                val field = compose.onNode(hasSetTextAction())
                field.performClick().performTextReplacement("Vérifier le tri")
                val send = compose.onNodeWithTag("conversation-send")
                val schedule = compose.onNodeWithContentDescription("Programmer un message")
                await(hasTestTag("conversation-send") and isEnabled())
                schedule.assertDoesNotExist()
                field.performTextReplacement(" /goal Vérifier le tri")
                compose
                    .onNodeWithTag("goal-hint")
                    .assertTextContains("Choisissez cette solution", substring = true)
                send.assertIsNotEnabled()

                compose.runOnIdle { chatId = PARENT }
                await(hasTestTag("comparison-choose-A") and isEnabled())
                compose.onNodeWithTag("comparison-choose-A").performScrollTo().performClick()
                await(hasText("A · Terminé · Solution retenue"))
                assertEquals(LEFT, opened.get())
                assertEquals("choose", actions.last().getValue("action").jsonPrimitive.content)
                assertEquals(LEFT, actions.last().getValue("candidateId").jsonPrimitive.content)

                compose.runOnIdle { chatId = opened.get() }
                await(hasSetTextAction() and isEnabled())
                field.performClick().performTextReplacement("Vérifier le tri")
                await(hasContentDescription("Programmer un message") and isEnabled())
                field.performTextReplacement("/goal Vérifier le tri")
                send.assertIsEnabled()
            } finally {
                compose.runOnIdle { mounted = false }
                compose.waitForIdle()
                if (connected) vm.api.closeStreams()
                compose.runOnIdle { store.clear() }
            }
        }
    }

    @Test
    fun comparisonsExcludeAcpAgentsAndCandidatesEvenForRestoredChoices() {
        val agent = mainAgentFixture("Agent")
        val catalog = ModelCatalog(connected = true)
        val choice = ComparisonChoice("codex", "alpha")
        val acp = agent.copy(provider = ACP, model = "work/fast")

        assertNotNull(choice.resolve(agent, catalog))
        assertNull(choice.resolve(acp, catalog))
        assertNull(ComparisonChoice(ACP, acp.model).resolve(agent, catalog))
    }

    @Test
    fun restoredLaunchCannotRetainOrResendUnprotectedText() {
        val safe =
            StartModelComparisonInput(
                agentId = LEFT,
                projectId = PROJECT,
                candidates = comparison.candidates.map { it.requested },
                revision = base,
                requestId = PARENT,
                task = comparison.task,
                tests = comparison.tests,
                maxConcurrentTasks = 1,
            )
        val sensitive = "ghp_0123456789abcdefghij"
        fun restored(request: StartModelComparisonInput) =
            ComposerState(ChatDraft(text = request.task, comparison = request)).draft("page")

        assertEquals(safe, restored(safe).comparison)
        assertNull(restored(safe.copy(task = sensitive)).comparison)
        assertNull(restored(safe.copy(tests = listOf("test-a $sensitive"))).comparison)
    }

    @Test
    fun readOnlyMembersCanStopEitherScopeButCannotSelect() {
        val fallback = first.copy(requested = first.requested.copy(speed = "fast"))
        val running = second.copy(state = "question", canRetry = false)
        val data = comparison.copy(candidates = listOf(fallback, running))
        compose.setContent {
            CairnTheme {
                Page { ComparisonSummary(data, true, true, {}, { _, _ -> fail() }) }
            }
        }
        compose.onNodeWithText("Tout arrêter").assertIsEnabled()
        compose.onNodeWithText("Vitesse Codex · Repli sur Standard").assertExists()
        compose.onNodeWithText("Pour relancer une tâche", substring = true).assertExists()
        compose.onNodeWithText("Arrêter B").assertIsEnabled()
        compose.onNodeWithTag("comparison-choose-A").assertIsNotEnabled()
        compose.onNodeWithText("B · Question en attente").assertExists()
    }

    @Test
    fun pausedQueueKeepsTheTrialStatusAndOnlyRunningTrialsCanStop() {
        val done =
            first.copy(
                queuePaused = true,
                tokens = 123,
                observedSpeed = "unconfirmed",
                humanInput = null,
            )
        var trial by mutableStateOf(second.copy(state = "paused", canRetry = false))
        compose.setContent {
            val data = comparison.copy(candidates = listOf(done, trial))
            CairnTheme {
                Page { ComparisonSummary(data, true, false, {}, { _, _ -> fail() }) }
            }
        }
        compose.onNodeWithText("A · Terminé").assertExists()
        compose.onNodeWithText("Vitesse Codex · Non confirmée", substring = true).assertExists()
        compose.onNodeWithText("Intervention humaine").assertDoesNotExist()
        compose.onNodeWithText("Saisie supplémentaire ou changement de modèle").assertExists()
        compose.onNodeWithText("File d’attente en pause").assertExists()
        compose.onNodeWithText("123 jetons du fil Codex", substring = true).assertExists()
        compose.onNodeWithText("B · En pause").assertExists()
        compose.onNodeWithText("Tout arrêter").assertDoesNotExist()
        compose.onNodeWithText("Arrêter B").assertDoesNotExist()

        compose.runOnIdle { trial = trial.copy(state = "running", queuePaused = true) }
        compose.onNodeWithText("B · En cours").assertExists()
        compose.onAllNodesWithText("File d’attente en pause").assertCountEquals(2)
        compose.onNodeWithText("Arrêter B").assertIsEnabled()
        compose.onNodeWithText("Tout arrêter").assertIsEnabled()
    }

    @Test
    fun afterSelectionOnlyTheOtherTrialCanBeStopped() {
        val resolved =
            first.copy(
                requested = ComparisonCandidate("neon", "antigravity"),
                observedProvider = "antigravity",
                observedSelection = "neon",
                observedModel = "neon-high",
            )
        val running =
            second.copy(
                state = "running",
                canRetry = false,
                requested = ComparisonCandidate("auto/demo", "opencode"),
                observedProvider = "opencode",
                observedSelection = "auto/demo",
                observedModel = "example/demo",
            )
        val data = comparison.copy(selectedId = LEFT, candidates = listOf(resolved, running))
        val action = AtomicReference<Pair<String, String?>>()
        compose.setContent {
            CairnTheme {
                Page {
                    ComparisonSummary(data, true, false, {}, { name, id -> action.set(name to id) })
                }
            }
        }
        compose.onNodeWithText("Sélection · neon").assertExists()
        compose.onNodeWithText("Sélection · auto/demo").assertExists()
        compose.onNodeWithText("Différent de la demande").assertDoesNotExist()
        compose.onNodeWithText("Tout arrêter").assertDoesNotExist()
        compose.onNodeWithText("Arrêter A").assertDoesNotExist()
        compose.onNodeWithText("Arrêter B").performScrollTo().performClick()
        assertEquals("stop" to RIGHT, action.get())
    }
}
