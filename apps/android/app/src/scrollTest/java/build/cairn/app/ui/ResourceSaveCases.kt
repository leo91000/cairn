package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModelStore
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/**
 * Native editors must retain the committed identity through refresh and response failures. Agent
 * creation is covered by `AgentPageCases`.
 */
abstract class ResourceSaveCases {
    @get:Rule val compose = createComposeRule()

    protected open fun captureFailure(name: String) = Unit

    @Test fun projectRefreshFailureKeepsTheCreatedProject() = saveAfterFailure("projects-reload")

    @Test
    fun pluginImportRefreshFailureKeepsTheImportedProject() =
        saveAfterFailure("import-reload", importing = true)

    @Test
    fun lostPluginImportResponseRecoversTheProjectBeforeUpdatingEdits() =
        saveAfterFailure("import-uncertain", importing = true, loseResponse = true)

    @Test
    fun lostProjectResponseReplaysTheOriginalCreationThenUpdatesTheEditedProject() =
        saveAfterFailure("projects-uncertain", loseResponse = true)

    @Test
    fun lateProjectCatalogKeepsTheUncertainCreationSourceDisabled() =
        saveAfterFailure(
            "projects-uncertain-late-catalog",
            loseResponse = true,
            delayCatalog = true,
        )

    @Test
    fun malformedResponseThenRejectedReplayKeepsTheProjectSourceAndIdentity() =
        saveAfterFailure("projects-malformed", rejectReplay = true, malformedResponse = true)

    @Test
    fun rejectedUpdateAfterRefreshFailureNamesTheCreatedProject() =
        saveAfterFailure("projects-reload-before-rejected-update", rejectReplay = true)

    @Test
    fun projectBaseBranchCanBeReplaced() =
        saveAfterFailure("projects-reload-branch", editBranch = true)

    @Test
    fun editorRevealsTheSameErrorOnRetry() {
        val message = "Échec de l’enregistrement."
        compose.setContent {
            var error by remember { mutableStateOf<String?>(null) }
            CairnTheme {
                Editor(
                    "Modifier",
                    busy = false,
                    error = error,
                    close = {},
                    save = { error = message },
                ) {
                    Spacer(Modifier.height(1200.dp))
                    Field("Nom", "Projet", {})
                }
            }
        }

        val field = compose.onNodeWithText("Nom")
        val feedback = compose.onNodeWithText(message)
        val save = compose.onNodeWithText("Enregistrer")
        field.performScrollTo().assertIsDisplayed()
        save.performClick()
        feedback.assertIsDisplayed()

        field.performScrollTo().assertIsDisplayed()
        feedback.assertIsNotDisplayed()
        save.performClick()
        feedback.assertIsDisplayed()
    }

    private fun saveAfterFailure(
        captureName: String,
        importing: Boolean = false,
        loseResponse: Boolean = false,
        rejectReplay: Boolean = false,
        malformedResponse: Boolean = false,
        editBranch: Boolean = false,
        delayCatalog: Boolean = false,
    ) {
        val savedId = "00000000-0000-4000-8000-000000000005"
        val uncertainResponse = loseResponse || malformedResponse
        val projectsPath = "/api/installations/fixture/api/projects"
        val createPath = if (importing) "$projectsPath/import" else projectsPath
        val mutations = CopyOnWriteArrayList<Pair<String, JsonObject>>()
        val failRefresh = AtomicBoolean(false)
        val closed = AtomicBoolean(false)
        val created = AtomicBoolean(false)
        var committed: JsonObject? = null
        val recoveryTimeline = CopyOnWriteArrayList<String>()
        val startedAt = System.nanoTime()

        fun traceRecovery(message: String) {
            val elapsedMillis = (System.nanoTime() - startedAt) / 1_000_000
            recoveryTimeline += "$elapsedMillis ms: $message"
        }

        val catalogRequested = CountDownLatch(1)
        val allowCatalog = CountDownLatch(if (delayCatalog) 1 else 0)
        val allowRecoveryProbe = CountDownLatch(1)
        val recoveryRefreshStarted = CountDownLatch(1)
        val allowRecoveryRefresh = CountDownLatch(1)
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (
                            (request.method == "POST" && path == createPath) ||
                                (request.method == "PUT" && path == "$projectsPath/$savedId")
                        ) {
                            val value =
                                wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                            mutations += request.method!! to value
                            if (loseResponse) traceRecovery("${request.method} $path")
                            if (rejectReplay && mutations.size == 2)
                                return MockResponse()
                                    .setResponseCode(429)
                                    .setBody("""{"error":"Réessayez"}""")
                            val first = !created.getAndSet(true)
                            if (first) committed = value
                            if (first && malformedResponse) return json("{}")
                            if (first && loseResponse)
                                return MockResponse()
                                    .setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST)
                            failRefresh.set(first)
                            val stored = if (request.method == "POST") committed!! else value
                            val projectPath =
                                if (importing) mapOf("path" to JsonPrimitive("/fixtures/imported"))
                                else emptyMap()
                            val settings =
                                if (importing && request.method == "POST") stored
                                else stored["settings"]!!.jsonObject
                            val output =
                                JsonObject(
                                    settings.filterKeys {
                                        it in
                                            setOf(
                                                "name",
                                                "path",
                                                "description",
                                                "baseBranch",
                                                "sourceMode",
                                            )
                                    } +
                                        projectPath +
                                        mapOf(
                                            "id" to JsonPrimitive(savedId),
                                            "origin" to JsonPrimitive(""),
                                            "revision" to
                                                JsonPrimitive("revision-${mutations.size}"),
                                            "createdAt" to JsonPrimitive(0L),
                                            "sourceMode" to
                                                (settings["sourceMode"] ?: JsonPrimitive("remote")),
                                        )
                                )
                            return json(output.toString())
                        }
                        if (loseResponse && created.get() && request.method == "GET") {
                            if (path.endsWith("/overview")) {
                                traceRecovery("GET /overview waiting for initial-error capture")
                                check(allowRecoveryProbe.await(20, TimeUnit.SECONDS))
                                traceRecovery("GET /overview released")
                            }
                            if (path.endsWith("/skills") && mutations.size == 1) {
                                traceRecovery("GET /skills recovery refresh waiting")
                                recoveryRefreshStarted.countDown()
                                check(allowRecoveryRefresh.await(20, TimeUnit.SECONDS))
                                traceRecovery("GET /skills recovery refresh released")
                            }
                        }
                        if (path.endsWith("/skills") && failRefresh.get())
                            return MockResponse()
                                .setResponseCode(409)
                                .setBody("""{"error":"Lecture refusée"}""")
                        if (path.endsWith("/api/plugins") && delayCatalog) {
                            traceRecovery("Project catalogue waiting for uncertain save")
                            catalogRequested.countDown()
                            check(allowCatalog.await(20, TimeUnit.SECONDS))
                            traceRecovery("Project catalogue released")
                        }
                        return json(
                            when {
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations" -> beaconInstallationsFixture()
                                // A plugin with a project source and one enabled account.
                                path.endsWith("/api/plugins") ->
                                    """{"packages":[{"id":"github","status":"active","active":"1.0.0","manifest":{"id":"github","name":"GitHub","projectSources":[{"name":"repositories","title":"GitHub repository"}],"version":"1.0.0","apiVersion":2,"capabilities":[]},"builtin":true,"versions":[],"setup":null}],"connections":[{"id":"acct","pluginId":"github","name":"octo","enabled":true,"settings":{},"status":{"state":"disconnected","message":null},"usage":{"hour":0}}],"capabilities":[]}"""
                                path.endsWith("/plugins/github/projects") ->
                                    """{"items":[{"id":"owner/repository","name":"owner/repository","description":"","defaultBranch":"main","badges":["Private"],"imported":false}],"nextPage":null}"""
                                path.endsWith("/overview") -> installationOverviewFixture()
                                path.endsWith("/models") -> """{"connected":true,"models":[]}"""
                                path.endsWith("/agents") ->
                                    """{"agents":[{"access":{"backend":"firecracker","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":["00000000-0000-4000-8000-000000000002"],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"d3153f9f-724b-59c3-9614-ab78f231c4d3","instructions":"","model":"","name":"Agent","plugins":[],"provider":"codex","reasoning":"high","revision":"fixture-revision","timeoutMinutes":0}]}"""
                                else -> emptyCollectionBody(request.requestUrl?.encodedPath)
                            },
                            delayBody = path.endsWith("/api/plugins") && delayCatalog,
                        )
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    NoOpSessionVault(),
                    beaconOrigin = "",
                )
            // Resolving the URL starts the server; StrictMode rejects that on the device main
            // thread.
            val origin = server.url("/").toString()
            val models = ViewModelStore().apply { put("fixture", vm) }
            compose.setContent {
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    if (vm.state.value.installation == null) vm.connect(origin)
                }
                val state = vm.state.collectAsState().value
                CairnTheme {
                    if (state.installation != null && !closed.get()) {
                        ProjectEditor(
                            vm,
                            state,
                            Project(
                                name = "Original",
                                path = "/fixtures/project",
                                sourceMode = if (importing) "local" else "remote",
                            ),
                            close = { closed.set(true) },
                        )
                    }
                }
            }
            fun waitFor(condition: () -> Boolean) =
                compose.waitUntil(20000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    condition()
                }
            try {
                waitFor { vm.state.value.installation != null && !vm.state.value.busy }
                if (importing) {
                    compose.waitUntil(20000) {
                        compose
                            .onAllNodesWithText("Dossier sur le serveur")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    compose.onNodeWithText("Dossier sur le serveur").performClick()
                    compose.onNodeWithText("GitHub repository").performClick()
                    compose.waitUntil(20000) {
                        compose
                            .onAllNodesWithText("owner/repository")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    compose.onNodeWithText("owner/repository").performScrollTo().performClick()
                }
                if (editBranch) {
                    compose
                        .onNodeWithText("Branche de base")
                        .performScrollTo()
                        .performTextReplacement("")
                    compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
                    compose
                        .onNodeWithText("Branche de base")
                        .performTextReplacement("invalid branch")
                    compose.onNodeWithText("Enregistrer").performSaveAfterTyping()
                    compose
                        .onNodeWithText("Saisissez un nom de branche de base valide.")
                        .assertExists()
                    assertTrue(mutations.isEmpty())
                    compose
                        .onNodeWithText("Branche de base")
                        .performScrollTo()
                        .performClick()
                        .performTextReplacement("develop")
                }
                compose
                    .onNode(hasScrollAction() and hasAnyDescendant(hasText("Nom")))
                    .performTouchInput { swipeUp() }
                if (editBranch) compose.onNodeWithText("Branche de base").assertIsFocused()
                compose.onNodeWithText("Enregistrer").performSaveAfterTyping()
                waitFor { mutations.isNotEmpty() && !vm.state.value.busy }
                assertFalse(closed.get())
                if (!uncertainResponse) {
                    compose
                        .onNodeWithText(
                            "Projet enregistré, mais le rechargement a échoué. Réessayez."
                        )
                        .assertIsDisplayed()
                }
                if (editBranch) compose.onNodeWithText("Branche de base").assertIsNotFocused()
                if (uncertainResponse)
                    compose.onNodeWithText("Sauvegarde", substring = true).assertIsDisplayed()
                captureFailure(captureName)
                if (uncertainResponse && !importing) {
                    if (delayCatalog) {
                        waitFor { catalogRequested.count == 0L }
                        compose.onNodeWithText("Dossier sur le serveur").assertDoesNotExist()
                        allowCatalog.countDown()
                    }
                    // The optional source catalogue loads independently of the save. A failed
                    // creation can return before the source selector has entered composition.
                    waitFor {
                        compose
                            .onAllNodesWithText("Dossier sur le serveur")
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    compose.onNodeWithText("Dossier sur le serveur").assertIsNotEnabled()
                }
                if (loseResponse) {
                    // A lost response also starts background recovery. Hold its refresh so this
                    // test exercises the disabled Save, then retry only after recovery completes.
                    assertTrue(vm.state.value.connectionLost)
                    traceRecovery(
                        "Initial failure: busy=${vm.state.value.busy}; connectionLost=${vm.state.value.connectionLost}; mutations=${mutations.size}"
                    )
                    allowRecoveryProbe.countDown()
                    waitFor { recoveryRefreshStarted.count == 0L && vm.state.value.busy }
                    compose.onNodeWithText("Enregistrer").assertIsNotEnabled()
                    compose.onNodeWithText("Nom").assertIsNotEnabled()
                    compose.onNodeWithText("Description").assertIsNotEnabled()
                    compose.onNodeWithText("Branche de base").assertIsNotEnabled()
                    if (!importing) {
                        compose.onNodeWithText("Chemin sur le serveur").assertIsNotEnabled()
                        compose.onNodeWithText("Dernière branche distante").assertIsNotEnabled()
                    }
                    compose.onNodeWithText("Enregistrer").performTouchInput { click() }
                    compose.runOnIdle {
                        assertEquals("Recovery must not replay the creation", 1, mutations.size)
                        assertFalse(closed.get())
                        traceRecovery(
                            "Save disabled and touched: busy=${vm.state.value.busy}; mutations=${mutations.size}"
                        )
                    }
                    allowRecoveryRefresh.countDown()
                    waitFor { !vm.state.value.connectionLost && !vm.state.value.busy }
                    compose.onNodeWithText("Enregistrer").assertIsEnabled()
                    compose.onNodeWithText("Nom").assertIsEnabled()
                    assertEquals(1, mutations.size)
                    traceRecovery(
                        "Recovery complete: busy=${vm.state.value.busy}; connectionLost=${vm.state.value.connectionLost}; mutations=${mutations.size}"
                    )
                }
                if (rejectReplay) {
                    compose.onNodeWithText("Enregistrer").performClick()
                    waitFor { mutations.size == 2 && !vm.state.value.busy }
                    if (!uncertainResponse) {
                        compose
                            .onNodeWithText(
                                "Projet enregistré, mais les dernières modifications n’ont pas été enregistrées. Réessayez."
                            )
                            .assertIsDisplayed()
                        captureFailure("projects-update")
                    }
                    if (!importing && uncertainResponse)
                        compose.onNodeWithText("Dossier sur le serveur").assertIsNotEnabled()
                }
                compose.onNodeWithText("Nom").performScrollTo().performTextReplacement("Modifié")
                compose.onNodeWithText("Enregistrer").performSaveAfterTyping()
                waitFor { closed.get() && !vm.state.value.busy }
                val expected =
                    when {
                        rejectReplay && !uncertainResponse -> listOf("POST", "PUT", "PUT")
                        rejectReplay -> listOf("POST", "POST", "POST", "PUT")
                        uncertainResponse -> listOf("POST", "POST", "PUT")
                        else -> listOf("POST", "PUT")
                    }
                assertEquals(expected, mutations.map { it.first })
                assertEquals(
                    "Modifié",
                    mutations
                        .last()
                        .second["settings"]!!
                        .jsonObject["name"]!!
                        .jsonPrimitive
                        .content,
                )
                if (editBranch) {
                    assertEquals(
                        "develop",
                        mutations
                            .first()
                            .second["settings"]!!
                            .jsonObject["baseBranch"]!!
                            .jsonPrimitive
                            .content,
                    )
                    assertEquals(
                        "develop",
                        mutations
                            .last()
                            .second["settings"]!!
                            .jsonObject["baseBranch"]!!
                            .jsonPrimitive
                            .content,
                    )
                }
                if (importing) {
                    val import = mutations.first().second
                    assertFalse("creationId" in import)
                    assertEquals("github", import["pluginId"]!!.jsonPrimitive.content)
                    assertEquals("repositories", import["source"]!!.jsonPrimitive.content)
                    assertEquals("acct", import["instance"]!!.jsonPrimitive.content)
                    assertEquals("owner/repository", import["id"]!!.jsonPrimitive.content)
                    assertEquals("main", import["baseBranch"]!!.jsonPrimitive.content)
                    assertEquals(
                        "/fixtures/imported",
                        mutations
                            .last()
                            .second["settings"]!!
                            .jsonObject["path"]!!
                            .jsonPrimitive
                            .content,
                    )
                    assertEquals(
                        "remote",
                        mutations
                            .last()
                            .second["settings"]!!
                            .jsonObject["sourceMode"]!!
                            .jsonPrimitive
                            .content,
                    )
                } else {
                    val creationId = mutations.first().second.getValue("creationId").jsonPrimitive
                    assertTrue(creationId.isString && creationId.content.isNotBlank())

                    // A rejected replay permits corrected settings, but keeps the creation ID.
                    for ((method, body) in mutations.drop(1)) {
                        if (method == "POST") assertEquals(creationId, body["creationId"])
                    }
                }
                if (uncertainResponse) assertEquals(mutations[0].second, mutations[1].second)
            } finally {
                allowCatalog.countDown()
                allowRecoveryProbe.countDown()
                allowRecoveryRefresh.countDown()
                models.clear()
                if (loseResponse) println(recoveryTimeline.joinToString("\n"))
            }
        }
    }

    private fun json(value: String, delayBody: Boolean = false) =
        MockResponse().setHeader("Content-Type", "application/json").setBody(value).apply {
            // Keep delivery asynchronous after the latch release to expose a missing UI wait.
            if (delayBody) setBodyDelay(1, TimeUnit.SECONDS)
        }
}

/**
 * Saves an editor right after typing in it. Its save bar follows the keyboard, which may still be
 * opening: a tap aimed at where the button was a frame ago can land beside it.
 */
internal fun SemanticsNodeInteraction.performSaveAfterTyping() {
    assertIsEnabled().performSemanticsAction(SemanticsActions.OnClick)
}
