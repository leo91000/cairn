package build.cairn.app.ui

import android.app.Application
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.view.inspector.WindowInspector
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.ExecutionResources
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

abstract class NodePlacementCases {
    protected open fun capture(name: String) {}

    /** Lets [millis] of main-thread time pass, as the page's polling sees it. */
    protected open fun elapse(millis: Long) = Thread.sleep(millis)

    @get:Rule val compose = createComposeRule()

    @Test
    fun retiringASwitchedNodeExplainsAgentsPlacementsAndTheOldRuntime() {
        var revoked = false
        var kept = false
        val previous =
            ExecutionNode(
                id = "9b7288b3-40e6-5ead-8948-ddf668adb25c",
                name = "Workstation",
                status = "online",
                agents =
                    listOf(
                        NodeAgent(
                            id = "a",
                            name = "Builder",
                            allNodes = false,
                        ),
                        NodeAgent(
                            id = "b",
                            name = "Everywhere",
                            allNodes = true,
                        ),
                    ),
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
        val next =
            ExecutionNode(
                id = "beac7d45-75ca-544c-a4f6-a61c1e5787f2",
                name = "Workstation GPU",
                status = "online",
                slots = 1,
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
        compose.setContent {
            CairnTheme {
                RetireNode(previous, next, Workspace(), { kept = true }) { revoked = true }
            }
        }
        compose
            .onNodeWithText("Workstation GPU utilise maintenant le runtime natif", substring = true)
            .assertExists()
        // Only agents granted this node by name lose it; "all nodes" agents keep others.
        compose
            .onNodeWithText("Agents autorisés sur l’ancien runtime : Builder.", substring = true)
            .assertExists()
        compose
            .onNodeWithText("reviennent au placement automatique", substring = true)
            .assertExists()
        compose
            .onNodeWithText("sudo docker rm -f cairn-execution-node", substring = true)
            .performScrollTo()
            .assertExists()
        capture("retire-switched-node")
        compose.onNodeWithText("Garder les deux pour l’instant").performScrollTo().performClick()
        compose.onNodeWithText("Révoquer l’ancien runtime").performScrollTo().performClick()
        compose.runOnIdle {
            assertTrue(kept)
            assertTrue(revoked)
        }
    }

    @Test
    fun largeTextKeepsTheRunnerLabelClearOfTheHealthBadge() {
        val node =
            wireJson.decodeFromString<ExecutionNode>(
                nodeWireFixture(
                    """{"id":"$LOCAL_NODE_ID","name":"Serveur local","status":"local","local":true,"executionReady":true}"""
                )
            )
        compose.setContent {
            CompositionLocalProvider(
                LocalDensity provides Density(LocalDensity.current.density, 2f)
            ) {
                CairnTheme {
                    // A 320 dp phone with the page's 20 dp margins.
                    Box(Modifier.width(280.dp)) {
                        MachineCard(node, nodeHealth(node), live = true) {}
                    }
                }
            }
        }
        val badge =
            compose
                .onNodeWithText("À configurer", useUnmergedTree = true)
                .getUnclippedBoundsInRoot()
        val runtime =
            compose
                .onNodeWithText("Runner du master · VM Firecracker", useUnmergedTree = true)
                .getUnclippedBoundsInRoot()
        assertTrue(runtime.top >= badge.bottom)
        assertTrue(runtime.right - runtime.left >= 180.dp)
    }

    @Test
    fun fleetShowsLiveUsageAndKeepsOfflineValuesInTheLastReport() {
        withFleet(
            """
                [
                  {
                    "id":"00000000-0000-4000-8000-000000000001",
                    "name":"Bureau GPU","status":"online","executionReady":true,"accepting":true,
                    "capabilities":{"backend":"native"},"nativeEnabled":true,"nativeAccounts":["owner"],
                    "nativeModeObserved":{"mode":"administrator"},
                    "occupiedSlots":1,"availableSlots":3,"usage":{"memoryMiB":2048,"diskMiB":25600},
                    "agents":[{"id":"builder","name":"Builder"},{"id":"review","name":"Review"}]
                  },
                  {
                    "id":"00000000-0000-4000-8000-000000000002",
                    "name":"Serveur de compilation","status":"online","executionReady":true,"accepting":true,
                    "occupiedSlots":2,"availableSlots":2,"usage":{"memoryMiB":7424,"diskMiB":16384},
                    "agents":[{"id":"builder","name":"Builder"}]
                  },
                  {
                    "id":"00000000-0000-4000-8000-000000000003",
                    "name":"Atelier","status":"offline","usage":{"memoryMiB":6144,"diskMiB":32768},
                    "slots":4,"runtimeSlots":2,"occupiedSlots":3,"availableSlots":1
                  }
                ]
                """
        ) {
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Bureau GPU").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("2 sur 3 en contact").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Bureau GPU").performScrollTo()
            compose.onNodeWithText("Natif · admin").assertIsDisplayed()
            compose.onNodeWithText("25 %").assertIsDisplayed()
            compose.onNodeWithText("78 %").assertIsDisplayed()
            compose.onNodeWithText("2 agents autorisés").assertIsDisplayed()
            compose.onNodeWithText("75 %").assertDoesNotExist()
            compose.onNodeWithText("100 %").assertDoesNotExist()
            capture("node-fleet")
            compose.onNodeWithText("Atelier").performScrollTo().performClick()
            compose.onNode(hasText("Slots occupés") and hasText("3 sur 2")).assertExists()
            compose.onNodeWithText("Aucune mesure récente", substring = true).assertExists()
            compose.onNodeWithText("6 Gio sur 8 Gio").assertExists()
        }
    }

    @Test
    fun nativeSupervisorRecoveryIsVisibleWithoutOpeningDetails() {
        withFleet(
            """[{"id":"native","name":"Desktop","status":"online","executionReady":false,"capabilities":{"backend":"native"},"diskAccounting":{"capturedAt":1,"localBytes":0,"unusedGrantedBytes":0,"hostFreeBytes":9999,"deduplicatedBytes":4096,"estimatedStarts":0},"updateError":"The native supervisor on this node cannot install this Cairn release. Rerun the installation command shown by the manager, then restart cairn-native-node when the node is idle."}]"""
        ) {
            val recovery =
                hasText("superviseur natif", substring = true) and
                    hasText("redémarrez cairn-native-node", substring = true)
            compose.waitUntil(20000) {
                compose.onAllNodes(recovery).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNode(recovery).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Desktop").performScrollTo().performClick()
            showDetails()
            compose
                .onNodeWithText("4 Kio dédupliqués depuis le démarrage de Cairn")
                .performScrollTo()
                .assertIsDisplayed()
            compose
                .onNodeWithText("Démarrages estimés avant préparation (8 Gio chacun) · 0")
                .performScrollTo()
                .assertIsDisplayed()
        }
    }

    /** The section's action, beside its title. */
    private fun showDetails() {
        compose.onNodeWithText("Détails techniques").performScrollTo()
        compose.onNodeWithText("Afficher").performScrollTo().performClick()
    }

    private fun machineAction(label: String) {
        compose.onNodeWithContentDescription("Actions de la machine").performClick()
        compose.onNodeWithText(label).performClick()
    }

    private fun withFleet(nodes: String, assertions: () -> Unit) {
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val body =
                            when (request.path!!.substringBefore('?')) {
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/nodes" -> nodes
                                "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
                                "/api/installations/fixture/api/agents" -> """{"agents":[]}"""
                                "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                else -> "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vm = connectedViewModel()
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    Surface(
                        Modifier.systemBarsPadding(),
                        color = MaterialTheme.colorScheme.background,
                    ) {
                        if (state.session.authenticated) NodesScreen(vm, state)
                    }
                }
            }
            assertions()
        }
    }

    @Test
    fun nativeAdministratorReviewShowsAffectedWorkAndRetainsFailedEffectiveMode() {
        MockWebServer().use { server ->
            val writes = CopyOnWriteArrayList<JsonObject>()
            val failed = AtomicBoolean(false)
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val body =
                            when (path) {
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/nodes/native-callers" -> "[]"
                                "/api/installations/fixture/api/nodes/aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503/native-mode" -> {
                                    val change =
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    writes += change
                                    if (change["confirm"]?.jsonPrimitive?.booleanOrNull == true) {
                                        failed.set(true)
                                        "{}"
                                    } else
                                        """{"previewId":"review","preview":{"mode":"administrator","trustedAccounts":["trusted"],"agents":[{"id":"builder","name":"Builder"},{"id":"verifier","name":"Verifier"}],"conversations":[{"id":"one","name":"Première conversation","status":"running","taskId":"fixture-task"},{"id":"two","name":"Deuxième conversation","status":"running","taskId":"fixture-task"}],"tasks":[{"id":"night","name":"Programmation nocturne","agentId":"builder"},{"id":"night","name":"Programmation nocturne","agentId":"verifier"}]}}"""
                                }
                                "/api/installations/fixture/api/nodes" -> {
                                    val status = if (failed.get()) "failed" else "applied"
                                    val requested =
                                        if (failed.get())
                                            ",\"nativeModeRequest\":{\"mode\":\"administrator\",\"generation\":\"g1\"},\"nativeModeStatus\":\"failed\""
                                        else ""
                                    // The next listing inserts a machine ahead of the open card.
                                    val prefix =
                                        if (failed.get())
                                            """{"id":"00000000-0000-4000-8000-000000000001","name":"Autre machine","status":"online","accepting":true,"executionReady":true,"slots":4,"availableSlots":0,"occupiedSlots":1,"capabilities":{"kvm":true},"agents":[{"id":"builder","name":"Builder"}]},{"id":"00000000-0000-4000-8000-000000000002","name":"Machine surchargée","status":"online","accepting":true,"executionReady":true,"slots":2,"availableSlots":0,"occupiedSlots":4,"capabilities":{"kvm":true},"agents":[{"id":"builder","name":"Builder"}]},"""
                                        else ""
                                    """[$prefix{"id":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503","name":"Machine jetable","status":"online","accepting":true,"slots":2,"capabilities":{"backend":"native"},"nativeModeObserved":{"mode":"protected","status":"$status"}$requested}]"""
                                }
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    private val values = mutableMapOf<String, String>()

                    override fun read(origin: String) = values[origin]

                    override fun write(origin: String, cookie: String?) {
                        if (cookie == null) values.remove(origin) else values[origin] = cookie
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme { if (state.session.authenticated) NodesScreen(vm, state) }
            }
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Machine jetable").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Machine jetable").performScrollTo().performClick()
            compose.waitUntil(20000) {
                compose
                    .onAllNodes(hasText("Passer en Natif administrateur") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            // The page renders before connect() finishes refreshing the workspace, and
            // vm.perform ignores actions until then. This control's own busy state does not
            // reflect it.
            compose.waitUntil(10000) { !vm.state.value.busy }
            compose
                .onNodeWithText("Passer en Natif administrateur")
                .performScrollTo()
                .performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Première conversation · running")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Deuxième conversation · running").assertExists()
            compose.onNodeWithText("Programmation nocturne").performScrollTo().assertExists()
            compose.onAllNodesWithText("Programmation nocturne").assertCountEquals(1)
            compose.runOnIdle { assertEquals(1, writes.size) }
            capture("native-administrator-review")
            compose
                .onNodeWithText("Confirmer l’accès et relancer les exécutions")
                .performScrollTo()
                .performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Échec : nouveaux placements bloqués.", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Natif protégé").performScrollTo().assertExists()
            compose.onNodeWithContentDescription("Retour").performClick()
            // Zero available slots does not imply every slot is occupied.
            compose.onNodeWithText("Aucun slot disponible").performScrollTo().assertExists()
            compose.onNodeWithText("0 slots libres sur 4 · 1 occupés").assertExists()
            // Lowering the capacity does not erase the count of existing workloads.
            compose.onNodeWithText("0 slots libres sur 2 · 4 occupés").assertExists()
            compose.onNodeWithText("Machine jetable").performScrollTo().performClick()
            compose
                .onNodeWithText("privilèges actuels non confirmés", substring = true)
                .performScrollTo()
                .assertExists()
            compose.runOnIdle {
                assertEquals("administrator", writes.last()["mode"]?.jsonPrimitive?.content)
                assertEquals("review", writes.last()["previewId"]?.jsonPrimitive?.content)
                assertEquals(true, writes.last()["confirm"]?.jsonPrimitive?.boolean)
            }
        }
    }

    @Test
    fun nativeNodeEditorRequiresExplicitPeopleAndSupportsSixExecutionSlots() {
        var saved: NodeConfiguration? = null
        val node =
            ExecutionNode(
                id = "beac7d45-75ca-544c-a4f6-a61c1e5787f2",
                name = "Desktop",
                status = "online",
                slots = 1,
                capabilities =
                    NodeCapabilities(
                        backend = "native",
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
        compose.setContent {
            CairnTheme {
                NodeEditor(
                    node,
                    Workspace(),
                    listOf(
                        NativeCaller(
                            id = "trusted",
                            email = "trusted@example.test",
                        )
                    ),
                    {},
                    { saved = it },
                )
            }
        }
        val imeReadiness = ImeAnimationReadiness()
        // Observe on a zero-size sibling, leaving Compose's own animation callback intact.
        val (editorWindow, imeObserver) =
            compose.runOnIdle {
                val window =
                    WindowInspector.getGlobalWindowViews().single { root ->
                        val attributes = root.layoutParams as? WindowManager.LayoutParams
                        attributes?.type == WindowManager.LayoutParams.TYPE_APPLICATION
                    }
                val observer = View(window.context)
                ViewCompat.setWindowInsetsAnimationCallback(observer, imeReadiness)
                requireNotNull(window.findViewById<ViewGroup>(android.R.id.content))
                    .addView(observer, 0, 0)
                window to observer
            }
        try {
            compose
                .onNodeWithText("Slots d’exécution")
                .assertIsEnabled()
                .performTextReplacement("6")
            // The editor's Dialog owns its focus and IME window, separate from setContent.
            compose.runOnIdle {
                editorWindow.findFocus()?.clearFocus()
                val keyboard = editorWindow.context.getSystemService(InputMethodManager::class.java)
                keyboard.hideSoftInputFromWindow(editorWindow.windowToken, 0)
            }
            compose.onNodeWithText("Slots d’exécution").assertIsNotFocused()
            // Root insets describe the target before the native animation ends. Wait for
            // both hidden insets and animation completion, then let Compose finish layout.
            compose.waitUntil(10000) {
                compose.runOnIdle {
                    imeReadiness.hidden(ViewCompat.getRootWindowInsets(editorWindow))
                }
            }
            compose.onNodeWithText("Réservation exclusive").assertDoesNotExist()
            compose.onNodeWithText("Personnes de confiance").performScrollTo().assertExists()
            val nativeToggle =
                compose
                    .onNodeWithText("Activer l’exécution native")
                    .performScrollTo()
                    .assertIsDisplayed()
            nativeToggle.performClick()
            try {
                nativeToggle.assertIsOn()
            } catch (failure: AssertionError) {
                // Preserve the failing device state before the fixture closes the editor.
                runCatching { capture("native-node-toggle-failure") }
                throw failure
            }
            compose.onNodeWithText("trusted@example.test").performScrollTo().performClick()
            capture("native-node-trust")
            compose.onNodeWithText("Enregistrer").performClick()
            compose.runOnIdle {
                assertEquals(true, saved?.nativeEnabled)
                assertEquals(listOf("trusted"), saved?.nativeAccounts)
                assertEquals(6, saved?.slots)
            }
            compose
                .onNodeWithContentDescription(helpLabel("Slots et budgets partagés"))
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithText("Tous les slots partagent ces budgets.", substring = true)
                .assertExists()
        } finally {
            compose.runOnIdle {
                ViewCompat.setWindowInsetsAnimationCallback(imeObserver, null)
                (imeObserver.parent as? ViewGroup)?.removeView(imeObserver)
            }
        }
    }

    @Test
    fun hidingTargetInsetsDoNotMeanTheImeAnimationHasFinished() {
        val readiness = ImeAnimationReadiness()
        val hidden =
            WindowInsetsCompat.Builder()
                .setInsets(WindowInsetsCompat.Type.ime(), Insets.NONE)
                .setVisible(WindowInsetsCompat.Type.ime(), false)
                .build()
        val hiding = WindowInsetsAnimationCompat(WindowInsetsCompat.Type.ime(), null, 200)
        val overlapping = WindowInsetsAnimationCompat(WindowInsetsCompat.Type.ime(), null, 200)
        val bars = WindowInsetsAnimationCompat(WindowInsetsCompat.Type.systemBars(), null, 200)

        assertTrue(readiness.hidden(hidden))
        readiness.onPrepare(hiding)
        // Android publishes these final insets before Compose's intermediate onProgress.
        assertFalse(readiness.hidden(hidden))
        readiness.onProgress(hidden, mutableListOf(hiding))
        assertFalse(readiness.hidden(hidden))
        readiness.onPrepare(overlapping)
        readiness.onEnd(hiding)
        assertFalse(readiness.hidden(hidden))
        readiness.onEnd(overlapping)
        readiness.onPrepare(bars)
        assertTrue(readiness.hidden(hidden))
        readiness.onEnd(bars)
    }

    @Test fun aNewNativeNodeIsConfiguredThenAsksWhichNativeAgentsMayUseIt() = nativeEnrollment(true)

    @Test
    fun dismissingTheConfigurationOfANewNativeNodeCancelsTheLastStep() = nativeEnrollment(false)

    private fun requestEnrollmentCode(code: String, enrolled: AtomicBoolean) {
        // The page renders before connect() finishes refreshing the workspace.
        compose.waitUntil(10000) {
            compose
                .onAllNodes(hasText("Créer un code d’inscription") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

        compose.onNodeWithText("Créer un code d’inscription").performScrollTo().performClick()
        compose.waitUntil(10000) {
            compose.onAllNodesWithText(code).fetchSemanticsNodes().isNotEmpty()
        }

        // The machine can only connect after the owner has read the code. An inventory
        // poll between the POST and the first rendered frame must not skip this step.
        enrolled.set(true)
    }

    private fun nativeEnrollment(save: Boolean) {
        MockWebServer().use { server ->
            val writes = CopyOnWriteArrayList<Pair<String, JsonObject>>()
            val enrolled = AtomicBoolean(false)
            val enrollmentConfigured = AtomicBoolean(false)
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (
                            request.method in listOf("POST", "PUT") &&
                                path.startsWith("/api/installations/fixture/api/nodes")
                        ) {
                            val body = request.body.readUtf8().ifBlank { "{}" }
                            writes += path to wireJson.parseToJsonElement(body).jsonObject
                            if (
                                request.method == "PUT" &&
                                    path.endsWith("/nodes/aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503")
                            )
                                enrollmentConfigured.set(true)
                        }

                        if (path == "/api/installations/fixture/api/mcps") {
                            // Exercise the form while the initial workspace refresh is still busy.
                            return MockResponse()
                                .setBody("""{"mcps":[]}""")
                                .setHeadersDelay(2, java.util.concurrent.TimeUnit.SECONDS)
                        }

                        val body =
                            when (path) {
                                "/api/installations/fixture/api/nodes/enrollments" -> {
                                    """{"code":"native-enrollment","expiresAt":4102444800000,"installCommand":"curl https://fixture.invalid/native | bash","backend":"native","nodeId":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"}"""
                                }
                                "/api/installations/fixture/api/nodes/native-callers" ->
                                    """[{"id":"trusted","email":"trusted@example.test"}]"""
                                "/api/installations/fixture/api/nodes" ->
                                    if (enrollmentConfigured.get())
                                        """[{"id":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503","name":"Desk","status":"online","accepting":true,"slots":1,"capabilities":{"backend":"native"},"agents":[]}]"""
                                    else if (enrolled.get())
                                        """[{"id":"9c2392e5-c83b-5811-b075-031baebd40b3","name":"Desk","status":"online","accepting":true,"slots":1,"capabilities":{"backend":"native"},"agents":[]},{"id":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503","name":"Desk","status":"online","accepting":true,"slots":1,"capabilities":{"backend":"native"},"agents":[]}]"""
                                    else "[]"
                                "/api/installations/fixture/api/agents" ->
                                    """{"agents":[{"access":{"backend":"firecracker","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":["00000000-0000-4000-8000-000000000002"],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"65a2e5b3-c5e4-5bb1-a839-36064775dd2a","instructions":"","model":"","name":"Agent VM","plugins":[],"provider":"codex","reasoning":"high","revision":"r1","timeoutMinutes":0},{"access":{"backend":"native","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":[],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"38235acc-317f-50db-b506-53809ad1c8a0","instructions":"","model":"","name":"Agent natif","plugins":[],"provider":"codex","reasoning":"high","revision":"r1","timeoutMinutes":0}]}"""
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
                                else ->
                                    if (request.method == "PUT") "{}"
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    private val values = mutableMapOf<String, String>()

                    override fun read(origin: String) = values[origin]

                    override fun write(origin: String, cookie: String?) {
                        if (cookie == null) values.remove(origin) else values[origin] = cookie
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme { if (state.session.authenticated) NodesScreen(vm, state) }
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithContentDescription("Ajouter une machine")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Ajouter une machine").performClick()
            compose.onNodeWithText("Nom de la machine").performTextInput("Desk")
            compose.onNodeWithText("Natif").performScrollTo().performClick()

            requestEnrollmentCode("native-enrollment", enrolled)
            // Once the machine connects, it is configured first: native execution and people.
            repeat(15) {
                if (
                    compose
                        .onAllNodesWithText("Activer l’exécution native")
                        .fetchSemanticsNodes()
                        .isEmpty()
                ) {
                    compose.mainClock.advanceTimeBy(2_000)
                    elapse(2_000)
                    compose.waitForIdle()
                }
            }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Activer l’exécution native")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            if (!save) {
                // Dismissed without saving: like the web, the last step is cancelled.
                compose.onNodeWithText("Annuler").performClick()
                repeat(6) {
                    compose.mainClock.advanceTimeBy(2_000)
                    elapse(2_000)
                    compose.waitForIdle()
                }
                compose.onNodeWithText("Qui peut utiliser « Desk » ?").assertDoesNotExist()
                compose.onNodeWithText("Activer l’exécution native").assertDoesNotExist()
                assertTrue(
                    writes.none {
                        it.first.startsWith(
                            "/api/installations/fixture/api/nodes/aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"
                        )
                    }
                )
                return
            }
            compose.onNodeWithText("Activer l’exécution native").performScrollTo().performClick()
            compose.onNodeWithText("trusted@example.test").performScrollTo().performClick()
            compose
                .onNodeWithText("GPU pour les navigateurs")
                .performScrollTo()
                .assertIsOn()
                .performClick()
            compose.onNodeWithText("Enregistrer").performClick()

            // Then the same add-only step, offering native agents only.
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Qui peut utiliser « Desk » ?")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNode(isOff() and hasText("Agent VM")).assertIsNotEnabled()
            compose.onNodeWithText("Agent en VM : réservé aux machines VM").assertExists()
            compose.onNode(isOff() and hasText("Agent natif")).assertIsEnabled().performClick()
            compose.onNodeWithText("Terminer").performScrollTo().performClick()
            compose.waitUntil(10000) {
                writes.any {
                    it.first ==
                        "/api/installations/fixture/api/nodes/aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503/agents"
                }
            }
            val configured = writes.first {
                it.first ==
                    "/api/installations/fixture/api/nodes/aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"
            }
            assertEquals(JsonPrimitive(true), configured.second["nativeEnabled"])
            assertEquals(JsonPrimitive(true), configured.second["browserGpuDisabled"])
            val grant =
                writes
                    .first {
                        it.first ==
                            "/api/installations/fixture/api/nodes/aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503/agents"
                    }
                    .second
            assertEquals(
                listOf("38235acc-317f-50db-b506-53809ad1c8a0"),
                grant["agentIds"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertEquals(JsonPrimitive(true), grant["add"])
            // The storage policy applies to native directories.
            compose.onNodeWithText("Desk").performScrollTo().performClick()
            compose.onNodeWithText("Stockage").performScrollTo().assertExists()
            showDetails()
            machineAction("Révoquer")
            compose.onNodeWithText("grep ^/var/lib/cairn-native/", substring = true).assertExists()
            compose.onNodeWithText("Copier la commande").performScrollTo().assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasText("Confirmer") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Confirmer").assertIsEnabled()
            compose
                .onNodeWithContentDescription(helpLabel("Désinstallation"))
                .performScrollTo()
                .performClick()
            compose
                .onNodeWithText("l’affiche et s’arrête avant de supprimer", substring = true)
                .assertExists()
        }
    }

    @Test
    fun suspendedChatTimelineShowsAStaticNoticeInsteadOfWorking() {
        MockWebServer().use { server ->
            val reservation =
                ExclusiveReservation(
                    id = "00000000-0000-4000-8000-000000000094",
                    nodeId = "b40903f9-0487-53d0-a309-c589f0cae405",
                    ownerChatId = "owner",
                    reason = "Compilation Android",
                    state = "acquired",
                )
            val execution =
                ConversationExecution(
                    chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    status = "running",
                    suspendedByExclusive = reservation,
                )
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Conversation suspendue",
                    agentName = "Agent principal",
                    status = "running",
                    execution = execution,
                    suspendedByExclusive = reservation,
                )
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val live =
                            when (path) {
                                "/api/installations/fixture/api/chats/stream" ->
                                    LiveState(chats = listOf(chat))
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream" ->
                                    LiveState(chat = chat)
                                else -> null
                            }
                        if (live != null) {
                            val frame =
                                "event: batch\nid: 0\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), live, true, false))}\n\n"
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .setBody(nodeWireFixture(request.path, frame))
                        }
                        val body =
                            when {
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                path == "/api/installations/fixture/api/agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.ListAgentsOutput(
                                            listOf(
                                                Agent(
                                                    exclusiveNodes = emptyList(),
                                                    plugins = emptyList(),
                                                    revision = "",
                                                    createdAt = 0,
                                                    access =
                                                        AccessPolicy(
                                                            mcpTools =
                                                                build.cairn.contracts.McpTools(
                                                                    emptyMap()
                                                                ),
                                                            projects = null,
                                                            skills = null,
                                                            mcps = null,
                                                        ),
                                                    id = MAIN_AGENT_ID,
                                                    name = "Agent principal",
                                                )
                                            )
                                        )
                                    )
                                path.endsWith("/models") -> """{"connected":true,"models":[]}"""
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vm = connectedViewModel()
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated) {
                        ChatScreen(
                            vm,
                            state,
                            "6cc6efab-10af-54c7-a91b-dcff664166a1",
                            openChat = {},
                        )
                    }
                }
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Suspendue (exclusivité) · Compilation Android")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithTag("agent-working").assertDoesNotExist()
            compose.onNodeWithTag("chat-working-avatar").assertDoesNotExist()
            capture("exclusive-chat-timeline")
        }
    }

    @Test
    fun ownerCanInspectAndReleaseAnExclusiveReservationWithoutClaimingNeighborsResumed() {
        MockWebServer().use { server ->
            val releasing = AtomicBoolean(false)
            val releases = CopyOnWriteArrayList<RecordedRequest>()
            val opened = CopyOnWriteArrayList<String>()
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val body =
                            when {
                                path ==
                                    "/api/installations/fixture/api/nodes/reservations/exclusive/00000000-0000-4000-8000-000000000094/release" -> {
                                    releases += request
                                    releasing.set(true)
                                    """{"id":"00000000-0000-4000-8000-000000000094","nodeId":"b40903f9-0487-53d0-a309-c589f0cae405","ownerChatId":"owner-chat","reason":"Compilation Android","state":"releasing","createdAt":100,"expiresAt":4102444800000,"waitUntil":4102444800000,"pausedChatIds":["neighbor-one","neighbor-two"],"minimumAvailableMemoryMiB":4096}"""
                                }
                                path == "/api/installations/fixture/api/nodes" ->
                                    """[{"id":"b40903f9-0487-53d0-a309-c589f0cae405","name":"Serveur réservé","status":"online","accepting":true,"executionReady":true,"capabilities":{"kvm":true},"slots":4,"occupiedSlots":2,"occupiedBy":["running-chat","gone"],"exclusiveReservation":{"id":"00000000-0000-4000-8000-000000000094","nodeId":"b40903f9-0487-53d0-a309-c589f0cae405","ownerChatId":"owner-chat","reason":"Compilation Android","state":"${if (releasing.get()) "releasing" else "acquired"}","createdAt":100,"expiresAt":4102444800000,"waitUntil":4102444800000,"pausedChatIds":["neighbor-one","neighbor-two"],"minimumAvailableMemoryMiB":4096}}]"""
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vm = connectedViewModel()
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                val conversations =
                    LiveSnapshot(
                        wireJson.decodeFromString(
                            """{"chats":[{"id":"running-chat","title":"Refaire l’index","agentName":"Builder","status":"running"},{"id":"elsewhere","title":"Autre machine","status":"running"}]}"""
                        )
                    )
                CompositionLocalProvider(LocalFilSnapshot provides FilSnapshot(conversations)) {
                    CairnTheme {
                        if (state.session.authenticated) NodesScreen(vm, state, opened::add)
                    }
                }
            }
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Serveur réservé").fetchSemanticsNodes().isNotEmpty()
            }
            // The card and the page name what holds the slots, and nothing that runs elsewhere.
            compose.onNodeWithText("Refaire l’index", substring = true).assertExists()
            compose.onNodeWithText("Autre machine", substring = true).assertDoesNotExist()
            compose.onNodeWithText("Serveur réservé").performScrollTo().performClick()
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Exclusivité acquise").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Sur ses slots").assertExists()
            compose.onNodeWithText("Refaire l’index").performScrollTo().performClick()
            assertEquals(listOf("running-chat"), opened.toList())
            opened.clear()
            compose.onNodeWithText("Compilation Android").assertExists()
            compose.onNodeWithText("2 conversations suspendues").assertExists()
            compose.onNodeWithText("Expire le", substring = true).assertExists()
            compose.onNodeWithText("RAM disponible demandée : 4 Gio").assertExists()
            compose.onNodeWithText("Ouvrir la conversation").performScrollTo().performClick()
            assertEquals(listOf("owner-chat"), opened.toList())
            capture("exclusive-reservation")
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasText("Libérer la réservation") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Libérer la réservation").performScrollTo().performClick()
            compose.waitUntil(10000) {
                releases.size == 1 &&
                    compose
                        .onAllNodesWithText("Reprise des autres tâches")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
            }
            assertEquals("POST", releases.single().method)
            assertEquals("fixture", releases.single().getHeader("X-CSRF-Token"))
            compose.onNodeWithText("Libérer la réservation").assertIsNotEnabled()
            compose.onNodeWithText("2 conversations suspendues").assertExists()
        }
    }

    @Test
    fun suspendedRunKeepsStorageFailuresVisibleAndExplainsAutomaticResume() {
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val body =
                            when (request.path!!.substringBefore('?')) {
                                "/api/installations/fixture/api/nodes/placement/neighbor" ->
                                    """{"nodes":[{"id":"b40903f9-0487-53d0-a309-c589f0cae405","name":"Serveur réservé","status":"online"}]}"""
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vm = connectedViewModel()
            val execution =
                mutableStateOf(
                    ConversationExecution(
                        chatId = "00000000-0000-4000-8000-000000000095",
                        status = "running",
                        nodeId = LOCAL_NODE_ID,
                        suspendedByExclusive =
                            ExclusiveReservation(
                                id = "00000000-0000-4000-8000-000000000094",
                                nodeId = "b40903f9-0487-53d0-a309-c589f0cae405",
                                ownerChatId = "owner-chat",
                                reason = "Compilation Android",
                                state = "acquired",
                                expiresAt = 4102444800000,
                            ),
                    )
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated) Page { NodePlacement(vm, execution.value) }
                }
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Suspendue pour une réservation exclusive")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Machine : Runner du master").performClick()
            compose.onNodeWithText("Compilation Android").assertExists()
            compose.onNodeWithText("Réservation jusqu’au", substring = true).assertExists()
            compose
                .onNodeWithText("Reprise automatique dès que la machine est libérée et disponible.")
                .assertExists()
            capture("exclusive-suspended-run")
            compose.onNodeWithContentDescription("Fermer Machine d’exécution").performClick()
            compose.runOnIdle { execution.value = execution.value.copy(status = "failed") }
            compose.onNodeWithText("Suspendue pour une réservation exclusive").assertDoesNotExist()
        }
    }

    @Test
    fun aRunningNativeConversationShowsItsStorageSynchronization() {
        MockWebServer().use { server ->
            val privilegeStatus = java.util.concurrent.atomic.AtomicReference("pending")
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val body =
                            when (request.path!!.substringBefore('?')) {
                                "/api/installations/fixture/api/nodes/placement/beac7d45-75ca-544c-a4f6-a61c1e5787f2" ->
                                    """{"nodes":[{"id":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503","name":"Bureau GPU","status":"online","capabilities":{"backend":"native"},"nativeModeStatus":"${privilegeStatus.get()}","nativeModeObserved":{"mode":"${if (privilegeStatus.get() == "applied") "administrator" else "protected"}"}}]}"""
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" -> beaconAccountFixture("fixture")
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vm = connectedViewModel()
            // A legacy native file workspace is only saved once execution stops.
            val execution =
                mutableStateOf(
                    ConversationExecution(
                        chatId = "beac7d45-75ca-544c-a4f6-a61c1e5787f2",
                        status = "running",
                        nodeId = "aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503",
                        executionBackend = "native",
                        storage = RunStorage(mode = "native"),
                    )
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated) Page { NodePlacement(vm, execution.value) }
                }
            }
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Disque local").fetchSemanticsNodes().isNotEmpty()
            }
            // Native directories report their usage while running, like VM disks.
            compose.runOnIdle {
                execution.value =
                    execution.value.copy(
                        storage = RunStorage(mode = "native", localBytes = 191392768)
                    )
            }
            compose.onNodeWithText("Disque local").assertExists()
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Machine : Bureau GPU")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Machine : Bureau GPU").performClick()
            compose
                .onNodeWithText("Dernière exécution : Natif protégé · GPU partagé")
                .assertExists()
            compose.onNodeWithText("Basculement en cours", substring = true).assertExists()
            privilegeStatus.set("failed")
            compose.waitUntil(20000) {
                compose.mainClock.advanceTimeBy(500)
                elapse(500)
                compose
                    .onAllNodesWithText("Échec du basculement", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            privilegeStatus.set("applied")
            compose.waitUntil(20000) {
                compose.mainClock.advanceTimeBy(500)
                elapse(500)
                compose
                    .onAllNodesWithText("Mode de la machine confirmé : Natif administrateur")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithText("Dernière exécution : Natif protégé · GPU partagé")
                .assertExists()
            compose.onNodeWithText("Sauvegarde entre les tours").assertExists()
            compose.onNodeWithText("Image disque locale de la VM").assertDoesNotExist()
            capture("native-run-synchronized")
        }
    }

    private fun connectedViewModel(): CairnViewModel =
        CairnViewModel(
            ApplicationProvider.getApplicationContext<Application>(),
            object : SessionVault {
                private val values = mutableMapOf<String, String>()

                override fun read(origin: String) = values[origin]

                override fun write(origin: String, cookie: String?) {
                    if (cookie == null) values.remove(origin) else values[origin] = cookie
                }
            },
            beaconOrigin = "",
        )

    @Test
    fun ownerCanPreferOrPinAnAuthorizedNode() {
        val expired = mutableStateOf(false)
        MockWebServer().use { server ->
            val saved = CopyOnWriteArrayList<JsonObject>()
            val moved = CopyOnWriteArrayList<JsonObject>()
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val body =
                            when {
                                path.endsWith("/move") -> {
                                    moved +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    """{"status":"moved","nodeId":"824f3da3-b37b-5713-9c61-06e3f54a7ff8"}"""
                                }
                                path ==
                                    "/api/installations/fixture/api/nodes/placement/00000000-0000-4000-8000-000000000095" &&
                                    request.method == "PUT" -> {
                                    saved +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    """{"nodes":[],"pinnedNodeId":null,"preferredNodeId":null}"""
                                }
                                path ==
                                    "/api/installations/fixture/api/nodes/placement/00000000-0000-4000-8000-000000000095" ->
                                    """{"nodes":[{"id":"b40903f9-0487-53d0-a309-c589f0cae405","name":"Mon serveur","status":"online"},{"id":"824f3da3-b37b-5713-9c61-06e3f54a7ff8","name":"Autre serveur","status":"online"}],"pinnedNodeId":null,"preferredNodeId":null}"""
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    private val values = mutableMapOf<String, String>()

                    override fun read(origin: String) = values[origin]

                    override fun write(origin: String, cookie: String?) {
                        if (cookie == null) values.remove(origin) else values[origin] = cookie
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated)
                        Page {
                            NodePlacement(
                                vm,
                                ConversationExecution(
                                    chatId = "00000000-0000-4000-8000-000000000095",
                                    status = "succeeded",
                                    environmentExpired = expired.value,
                                    nodeId = "b40903f9-0487-53d0-a309-c589f0cae405",
                                    resources =
                                        ExecutionResources(
                                            cpu = 2,
                                            memoryMiB = 4096,
                                            diskMiB = 32768,
                                        ),
                                    storage =
                                        RunStorage(
                                            mode = "vm-image",
                                            localBytes = 191392768,
                                        ),
                                ),
                            )
                        }
                }
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Machine : Mon serveur", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Machine : Mon serveur").performClick()
            compose.onNodeWithText("Image disque locale de la VM").assertExists()
            compose.onNodeWithText("182,5 Mio sur cette machine").assertExists()
            capture("execution-sheet")
            compose.onNodeWithText("Enregistrer").performScrollTo().assertIsNotEnabled()
            compose.onNodeWithText("Préférer").performClick()
            // The sheet renders before connect() finishes refreshing the workspace, and
            // vm.perform ignores actions until then.
            compose.waitUntil(10000) { !vm.state.value.busy }
            compose.onNodeWithText("Enregistrer").performScrollTo().performClick()
            // Receipt by the server precedes the response and its UI confirmation.
            compose.waitUntil(10000) {
                saved.size == 1 &&
                    compose
                        .onAllNodesWithText("Préférence enregistrée", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
            }
            assertEquals(
                "b40903f9-0487-53d0-a309-c589f0cae405",
                saved[0]["selection"]?.jsonObject?.get("preferredNodeId")?.jsonPrimitive?.content,
            )
            assertEquals(JsonNull, saved[0]["selection"]?.jsonObject?.get("pinnedNodeId"))
            compose.onNodeWithText("Fixer").performScrollTo().performClick()
            compose.onNodeWithText("Enregistrer").performScrollTo().performClick()
            compose.waitUntil(10000) {
                saved.size == 2 &&
                    compose
                        .onAllNodesWithText("Préférence enregistrée", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
            }
            assertEquals(
                "b40903f9-0487-53d0-a309-c589f0cae405",
                saved[1]["selection"]?.jsonObject?.get("pinnedNodeId")?.jsonPrimitive?.content,
            )
            assertEquals(JsonNull, saved[1]["selection"]?.jsonObject?.get("preferredNodeId"))
            compose.onNodeWithText("Préférence enregistrée", substring = true).assertExists()
            // Changing node discards files; it does not require a published recovery point.
            compose.onNodeWithText("Déplacer…").performScrollTo().performClick()
            compose.onNodeWithText("Déplacer maintenant").performScrollTo().assertIsEnabled()
            compose.onNodeWithText("Déplacer maintenant").performClick()
            compose
                .onNodeWithText(
                    "Les fichiers de travail de cette conversation seront perdus.",
                    substring = true,
                )
                .assertExists()
            assertTrue(moved.isEmpty())
            capture("node-change-confirm")
            compose.onNodeWithText("Annuler").performClick()
            assertTrue(moved.isEmpty())
            compose.onNodeWithText("Déplacer maintenant").performClick()
            compose.onNodeWithText("Confirmer").performClick()
            compose.waitUntil(10000) { moved.isNotEmpty() }
            assertEquals(true, moved[0]["discardWorkingFiles"]?.jsonPrimitive?.boolean)
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Changer de machine ?").fetchSemanticsNodes().isEmpty()
            }
            compose.runOnIdle { expired.value = true }
            compose.onNodeWithText("Déplacer…").performScrollTo().performClick()
            compose.onNodeWithText("Déplacer maintenant").performScrollTo().performClick()
            compose.waitUntil(10000) { moved.size == 2 }
            compose.onNodeWithText("Changer de machine ?").assertDoesNotExist()
            assertNotEquals(true, moved[1]["discardWorkingFiles"]?.jsonPrimitive?.booleanOrNull)
        }
    }

    @Test
    fun backendMigrationRequiresConfirmationAndFollowsItsCompletion() {
        backendMigrationCompletion(false)
    }

    @Test
    fun automaticMigrationCompletesBeforeOfferingExplicitReverseConversion() {
        backendMigrationCompletion(true)
    }

    @Test
    fun expiredBackendChangeConfirmsAnEmptyEnvironmentAndPreservesTheConversation() {
        backendMigrationCompletion(false, expired = true)
    }

    private fun backendMigrationCompletion(automatic: Boolean, expired: Boolean = false) {
        MockWebServer().use { server ->
            val submitted = CopyOnWriteArrayList<JsonObject>()
            val completed = AtomicBoolean(false)
            val refreshed = AtomicInteger(0)
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val body =
                            when {
                                path.endsWith("/backend-migration") && request.method == "POST" -> {
                                    submitted +=
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject
                                    "{}"
                                }
                                path.endsWith("/backend-migration") ->
                                    """{"required":${!automatic && !completed.get()},"optional":$automatic,"environmentExpired":$expired,"fromBackend":"${if (completed.get()) "native" else "firecracker"}","toBackend":"${if (automatic && completed.get()) "firecracker" else "native"}","pending":${submitted.isNotEmpty() && !completed.get()},"nodes":[{"id":"475328ca-1491-5a74-abfb-fb52c2e04160","name":"Desktop GPU"}]}"""
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path.endsWith("/overview") -> installationOverviewFixture()
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    private val values = mutableMapOf<String, String>()

                    override fun read(origin: String) = values[origin]

                    override fun write(origin: String, cookie: String?) {
                        if (cookie == null) values.remove(origin) else values[origin] = cookie
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.session.authenticated)
                        Page { BackendMigration(vm, "run") { refreshed.incrementAndGet() } }
                }
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithText("Migrer cette conversation…")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Migrer cette conversation…").performScrollTo().performClick()
            val inConfirmation = hasAnyAncestor(isDialog())
            compose
                .onNode(
                    hasText(
                        if (expired) "La première admission attend la capacité"
                        else "Les fichiers de travail de cette conversation seront perdus.",
                        substring = true,
                    ) and inConfirmation
                )
                .assertExists()
            if (expired) {
                compose
                    .onNode(
                        hasText(
                            "L’historique, les pièces jointes et les artefacts sont conservés",
                            substring = true,
                        ) and inConfirmation
                    )
                    .assertExists()
                compose
                    .onNode(
                        hasText("L’environnement d’origine est conservé", substring = true) and
                            inConfirmation
                    )
                    .assertDoesNotExist()
            } else {
                compose
                    .onNode(
                        hasText(
                            "Cairn conserve l’attente, les résultats enregistrés",
                            substring = true,
                        ) and inConfirmation
                    )
                    .assertExists()
            }
            assertTrue(submitted.isEmpty())
            capture(if (expired) "expired-backend-confirm" else "backend-migration-confirm")
            // The migration renders before connect() finishes refreshing the workspace, and
            // vm.perform ignores actions until then.
            compose.waitUntil(10000) { !vm.state.value.busy }
            compose.onNode(hasText("Confirmer") and inConfirmation).performClick()
            compose.waitUntil(10000) { submitted.isNotEmpty() }
            assertEquals("native", submitted[0]["backend"]?.jsonPrimitive?.content)
            assertEquals(
                "475328ca-1491-5a74-abfb-fb52c2e04160",
                submitted[0]["nodeId"]?.jsonPrimitive?.content,
            )
            assertEquals(true, submitted[0]["confirm"]?.jsonPrimitive?.boolean)
            if (expired) assertFalse("discardWorkingFiles" in submitted[0])
            else assertEquals(true, submitted[0]["discardWorkingFiles"]?.jsonPrimitive?.boolean)
            completed.set(true)
            elapse(2000)
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Mode d’exécution changé.", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            if (automatic) {
                compose.onNodeWithText("Migrer cette conversation…").assertDoesNotExist()
                compose
                    .onNodeWithText("Changer encore l’environnement")
                    .performScrollTo()
                    .performClick()
                compose.onNodeWithText("Passage à une VM Firecracker facultatif.").assertExists()
                compose
                    .onNodeWithContentDescription(helpLabel("Changer le mode d’exécution"))
                    .performScrollTo()
                    .performClick()
                compose
                    .onNodeWithText(
                        "Vous pouvez choisir explicitement une VM Firecracker",
                        substring = true,
                    )
                    .assertExists()
            }
            assertEquals(1, refreshed.get())
        }
    }

    @Test
    fun anotherMachineNeverInheritsTheCodeOfABackendSwitch() {
        MockWebServer().use { server ->
            val codes = AtomicInteger()
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        val body =
                            when {
                                path.endsWith("/nodes/enrollments") -> {
                                    val backend =
                                        wireJson
                                            .parseToJsonElement(request.body.readUtf8())
                                            .jsonObject["backend"]
                                    """{"code":"code-${codes.incrementAndGet()}","expiresAt":4102444800000,"installCommand":"curl https://fixture.invalid/install | bash","backend":$backend,"nodeId":"aa3fdfe2-c3db-5061-bfdc-7aeeeceb3503"}"""
                                }
                                path.endsWith("/api/nodes") ->
                                    """[{"id":"b40903f9-0487-53d0-a309-c589f0cae405","name":"Serveur test","status":"online","accepting":true,"agents":[]}]"""
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path.endsWith("/api/overview") -> installationOverviewFixture()
                                path.endsWith("/api/projects") -> """{"projects":[]}"""
                                path.endsWith("/api/agents") -> """{"agents":[]}"""
                                path.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                else -> "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body))
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    object : SessionVault {
                        override fun read(origin: String): String? = null

                        override fun write(origin: String, cookie: String?) {}
                    },
                    beaconOrigin = "",
                )
            val origin = server.url("/").toString()
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(origin)
                }
                CairnTheme { if (state.session.authenticated) NodesScreen(vm, state) }
            }
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Serveur test").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Serveur test").performClick()
            compose.onNodeWithContentDescription("Actions de la machine").performClick()
            compose.onNodeWithText("Passer en natif").performClick()
            requestEnrollmentCode("code-1", AtomicBoolean())
            compose.onNodeWithText("Passer en natif").assertExists()

            repeat(2) { compose.onNodeWithContentDescription("Retour").performClick() }
            compose.onNodeWithContentDescription("Ajouter une machine").performClick()
            compose.onNodeWithText("code-1").assertDoesNotExist()
            compose.onNodeWithText("Ajouter une machine").assertExists()
            compose.onNodeWithText("Créer un code d’inscription").assertIsNotEnabled()

            // Its own pending code stays readable, under the name it was created for.
            compose.onNodeWithText("Nom de la machine").performTextInput("Desk")
            requestEnrollmentCode("code-2", AtomicBoolean())
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithContentDescription("Ajouter une machine").performClick()
            compose.onNodeWithText("code-2").assertExists()
            compose.onNodeWithText("Desk · VM").assertExists()
        }
    }

    @Test
    fun ownerCanEnrollConfigureAndRevokeANode() {
        MockWebServer().use { server ->
            val writes = CopyOnWriteArrayList<Pair<String, JsonObject>>()
            var revoked = false
            var configured = false
            var granted = false
            val enrolled = AtomicBoolean(false)
            var cleaned = false
            val cleanupReads = AtomicInteger()
            // Granted from its agent page in another window while the last step is open.
            var grantedElsewhere = false
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (
                            request.method in listOf("POST", "PUT") &&
                                path.startsWith("/api/installations/fixture/api/nodes")
                        ) {
                            val body = request.body.readUtf8().ifBlank { "{}" }
                            writes += path to wireJson.parseToJsonElement(body).jsonObject
                        }
                        val body =
                            when {
                                path == "/api/installations/fixture/api/nodes/enrollments" -> {
                                    """{"code":"fixture-enrollment","nodeId":"f65d5a2a-81d0-5580-bfa4-7ec33313e328","expiresAt":4102444800000,"installCommand":"curl https://fixture.invalid/install | bash"}"""
                                }
                                path ==
                                    "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/revoke" -> {
                                    revoked = true
                                    """{"releasedPlacements":0}"""
                                }
                                path ==
                                    "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405" -> {
                                    configured = true
                                    "{}"
                                }
                                path == "/api/installations/fixture/api/nodes/settings" ->
                                    writes.lastOrNull { it.first == path }?.second?.toString()
                                        ?: """{"disconnectTimeoutSeconds":60,"shutdownTimeoutSeconds":300}"""
                                path ==
                                    "/api/installations/fixture/api/nodes/f65d5a2a-81d0-5580-bfa4-7ec33313e328/agents" -> {
                                    granted = true
                                    "{}"
                                }
                                path ==
                                    "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/stale-disks/delete" -> {
                                    val id = writes.last().second["operationId"]
                                    """{"operationId":$id,"total":1,"freed":0,"freedMiB":0,"pending":1,"retrying":0,"failed":0}"""
                                }
                                path.startsWith(
                                    "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/stale-disks/"
                                ) -> {
                                    if (cleanupReads.incrementAndGet() == 1)
                                        return MockResponse().setResponseCode(502)
                                    cleaned = true
                                    """{"operationId":"${path.substringAfterLast('/')}","total":1,"freed":1,"freedMiB":2048,"pending":0,"retrying":0,"failed":0}"""
                                }
                                path == "/api/installations/fixture/api/nodes" ->
                                    """[{"id":"b40903f9-0487-53d0-a309-c589f0cae405","name":"Serveur test","status":"${if (revoked) "revoked" else "online"}","revoked":$revoked,"accepting":true,"limits":{"cpu":4,"memoryMiB":8192,"diskMiB":65536},"storage":{"reserveMiB":4096},"agents":[],"exclusiveAgents":[],"staleDisks":{"count":${if (cleaned) 0 else 1},"diskMiB":2048}}${if (enrolled.get()) """,{"id":"f65d5a2a-81d0-5580-bfa4-7ec33313e328","name":"Nouvelle node","status":"online","accepting":true,"agents":[{"id":"ebfa691e-a987-5771-8e65-e1e51d1e4bb5","name":"Agent autorisé"},{"id":"ce26d2b8-ac9e-597f-a8ff-d2d679cbe59c","name":"Agent global","allNodes":true}${if (grantedElsewhere) """,{"id":"8d489b40-6d91-5e69-ab94-d43fa270f612","name":"Agent tardif"}""" else ""}${if (granted) """,{"id":"d3153f9f-724b-59c3-9614-ab78f231c4d3","name":"Agent test"}""" else ""}]}""" else ""}]"""
                                path == "/api/installations/fixture/api/agents" ->
                                    """{"agents":[{"access":{"backend":"firecracker","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":["00000000-0000-4000-8000-000000000002"],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"d3153f9f-724b-59c3-9614-ab78f231c4d3","instructions":"","model":"","name":"Agent test","plugins":[],"provider":"codex","reasoning":"high","revision":"fixture-revision","timeoutMinutes":0},{"access":{"backend":"firecracker","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":["f65d5a2a-81d0-5580-bfa4-7ec33313e328"],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"ebfa691e-a987-5771-8e65-e1e51d1e4bb5","instructions":"","model":"","name":"Agent autorisé","plugins":[],"provider":"codex","reasoning":"high","revision":"fixture-revision","timeoutMinutes":0},{"access":{"backend":"firecracker","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":["00000000-0000-4000-8000-000000000002"],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"8d489b40-6d91-5e69-ab94-d43fa270f612","instructions":"","model":"","name":"Agent tardif","plugins":[],"provider":"codex","reasoning":"high","revision":"fixture-revision","timeoutMinutes":0},{"access":{"backend":"firecracker","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":null,"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"ce26d2b8-ac9e-597f-a8ff-d2d679cbe59c","instructions":"","model":"","name":"Agent global","plugins":[],"provider":"codex","reasoning":"high","revision":"fixture-revision","timeoutMinutes":0},{"access":{"backend":"native","delegation":false,"installation":false,"mcpTools":{},"mcps":null,"nodes":[],"projects":null,"sandbox":"yolo","skills":null},"createdAt":0,"description":"","exclusiveNodes":[],"id":"38235acc-317f-50db-b506-53809ad1c8a0","instructions":"","model":"","name":"Agent natif","plugins":[],"provider":"codex","reasoning":"high","revision":"fixture-revision","timeoutMinutes":0}]}"""
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path == "/api/account/session" -> beaconAccountFixture("fixture")
                                path == "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                else ->
                                    if (
                                        request.requestUrl
                                            ?.encodedPath
                                            ?.endsWith("/api/projects") == true
                                    )
                                        """{"projects":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/agents") ==
                                            true
                                    )
                                        """{"agents":[]}"""
                                    else if (
                                        request.requestUrl?.encodedPath?.endsWith("/api/mcps") ==
                                            true
                                    )
                                        """{"mcps":[]}"""
                                    else "[]"
                            }
                        return MockResponse().setBody(nodeWireFixture(request.path, body)).apply {
                            // Keep the save busy while the subsequent node refresh is in flight.
                            if (path == "/api/installations/fixture/api/nodes" && configured)
                                setBodyDelay(1, java.util.concurrent.TimeUnit.SECONDS)
                            else if (
                                path == "/api/installations/fixture/api/nodes" &&
                                    writes.any {
                                        it.first ==
                                            "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/storage"
                                    }
                            )
                                setBodyDelay(200, java.util.concurrent.TimeUnit.MILLISECONDS)
                        }
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    private val values = mutableMapOf<String, String>()

                    override fun read(origin: String) = values[origin]

                    override fun write(origin: String, cookie: String?) {
                        if (cookie == null) values.remove(origin) else values[origin] = cookie
                    }
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme { if (state.session.authenticated) NodesScreen(vm, state) }
            }
            compose.waitUntil(20000) {
                compose
                    .onAllNodesWithContentDescription("Ajouter une machine")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.waitUntil(20000) {
                compose.onAllNodesWithText("Serveur test").fetchSemanticsNodes().isNotEmpty()
            }
            // The fleet stays compact until a machine is opened.
            compose.onNodeWithText("0 slots libres maintenant").assertDoesNotExist()
            compose.onNodeWithText("Aucune machine ne prend de nouveaux travaux").assertExists()
            compose.onNodeWithText("1 sur 1 en contact").assertExists()
            compose.onNodeWithText("Stockage").assertDoesNotExist()
            compose.onNodeWithText("Serveur test").performClick()
            compose.onNodeWithText("Stockage").assertExists()
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithText("Stockage").assertDoesNotExist()
            capture("nodes")
            compose.onNodeWithText("Serveur test").performScrollTo().performClick()
            compose
                .onNodeWithText(
                    "Aucun agent ne peut encore utiliser cette machine.",
                    substring = true,
                )
                .assertExists()
            compose.onNode(hasText("Slots occupés") and hasText("0 sur 4")).assertExists()
            capture("machine")
            compose.onNodeWithText("Stockage").performScrollTo().performClick()
            compose.onNodeWithText("Espace libre minimum (Mio)").performTextReplacement("2048")
            compose.onNodeWithText("Cache propre (Mio)").assertDoesNotExist()
            compose.onNodeWithText("Synchroniser toutes les (secondes)").assertDoesNotExist()
            capture("storage")
            compose.onNodeWithText("Enregistrer").performSaveAfterTyping()
            compose.waitUntil(10000) {
                writes.any {
                    it.first ==
                        "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/storage"
                } &&
                    compose
                        .onAllNodesWithText("Stockage · Serveur test")
                        .fetchSemanticsNodes()
                        .isEmpty()
            }
            val storage =
                writes
                    .first {
                        it.first ==
                            "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/storage"
                    }
                    .second
            assertEquals("fixture", storage["revision"]!!.jsonPrimitive.content)
            val policy = storage["storage"]!!.jsonObject
            // Generated contracts omit unchanged policy defaults from the request.
            assertEquals(setOf("reserveMiB"), policy.keys)
            assertEquals(2048, policy["reserveMiB"]!!.jsonPrimitive.int)
            // Agent access is read-only here: it is set on each agent's page.
            compose.onNodeWithText("Choisir les agents").assertDoesNotExist()
            compose.onNodeWithText("Aucun agent ne peut exécuter ici.").assertExists()
            compose.onNodeWithText("Aucun agent ne peut la réserver en exclusivité.").assertExists()
            compose.onNodeWithText("Gérer").assertExists()
            compose.onNodeWithText("Anciens disques : 2 Gio (1 conversation)").assertExists()
            compose.onNodeWithText("Libérer").performScrollTo().performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasText("Confirmer") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Confirmer").performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Disques traités : 0 sur 1")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("2 Gio libérés · Suppressions : 1 · Refus : 0")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            assertEquals(1, writes.count { it.first.endsWith("/stale-disks/delete") })
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Nettoyage terminé").fetchSemanticsNodes().isEmpty()
            }
            compose.waitUntil(10000) {
                writes.any {
                    it.first ==
                        "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/stale-disks/delete"
                } &&
                    compose
                        .onAllNodesWithText("Anciens disques", substring = true)
                        .fetchSemanticsNodes()
                        .isEmpty()
            }
            compose.onNodeWithContentDescription("Retour").performClick()
            compose.onNodeWithText("Délais des machines").performScrollTo().performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Suspension après déconnexion (secondes)")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            capture("installation-timing")
            compose.onNodeWithText("Intervalle (secondes)").assertDoesNotExist()
            compose.onNodeWithText("Budget du cache de publication (Gio)").assertDoesNotExist()
            compose.onNodeWithText("Attente de capacité maximale (secondes)").assertDoesNotExist()
            compose
                .onNodeWithText("Suspension après déconnexion (secondes)")
                .performTextReplacement("30")
            compose.onNodeWithText("Enregistrer").performSaveAfterTyping()
            compose.waitUntil(10000) {
                writes.any { it.first == "/api/installations/fixture/api/nodes/settings" } &&
                    compose
                        .onAllNodesWithText("Suspension après déconnexion (secondes)")
                        .fetchSemanticsNodes()
                        .isEmpty()
            }
            assertEquals(
                30,
                writes
                    .first { it.first == "/api/installations/fixture/api/nodes/settings" }
                    .second["disconnectTimeoutSeconds"]!!
                    .jsonPrimitive
                    .int,
            )
            compose.onNodeWithText("Serveur test").performScrollTo().performClick()
            compose.onNodeWithText("Configurer", substring = false).performScrollTo().performClick()
            compose.onNodeWithText("Budget CPU partagé").performTextReplacement("3")
            compose.onNodeWithText("Slots d’exécution").performTextReplacement("12")
            compose.onNodeWithText("Autoriser Agent test").assertDoesNotExist()
            compose.onNodeWithText("Enregistrer").performSaveAfterTyping()
            compose.waitUntil(10000) {
                writes.any {
                    it.first ==
                        "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405"
                }
            }
            assertEquals(
                3,
                writes
                    .first {
                        it.first ==
                            "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405"
                    }
                    .second["limits"]!!
                    .jsonObject["cpu"]!!
                    .jsonPrimitive
                    .int,
            )
            // Exclusive grants stay with the agents: the node never sends them.
            assertFalse(
                "exclusiveAgents" in
                    writes
                        .first {
                            it.first ==
                                "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405"
                        }
                        .second
            )
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Budget CPU partagé").fetchSemanticsNodes().isEmpty()
            }
            machineAction("Révoquer")
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasText("Confirmer") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose
                .onNodeWithText(
                    "Les fichiers de travail de cette conversation seront perdus.",
                    substring = true,
                )
                .assertExists()
            capture("node-revoke-confirm")
            compose.onNodeWithText("Confirmer").assertIsEnabled().performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Révoquées").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Afficher").performScrollTo().performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("N’a plus accès", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            assertTrue(
                writes.any {
                    it.first ==
                        "/api/installations/fixture/api/nodes/b40903f9-0487-53d0-a309-c589f0cae405/revoke"
                }
            )
            assertEquals(
                true,
                writes
                    .first { it.first.endsWith("/revoke") }
                    .second["discardWorkingFiles"]
                    ?.jsonPrimitive
                    ?.boolean,
            )
            compose.onNodeWithContentDescription("Ajouter une machine").performClick()
            compose.onNodeWithText("Nom de la machine").performTextInput("Nouvelle node")
            requestEnrollmentCode("fixture-enrollment", enrolled)
            assertEquals(
                "Nouvelle node",
                writes
                    .first { it.first == "/api/installations/fixture/api/nodes/enrollments" }
                    .second["name"]
                    ?.jsonPrimitive
                    ?.content,
            )
            // Once the machine connects, the last step asks who may use it, nothing pre-checked
            // except agents already allowed on every node.
            // The page polls every 10 seconds. Its clock keeps moving while each answer arrives.
            compose.waitUntil(20000) {
                compose.mainClock.advanceTimeBy(500)
                elapse(500)
                compose
                    .onAllNodesWithText("Qui peut utiliser « Nouvelle node » ?")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            capture("first-agents")
            compose.onNodeWithText("Autorisé sur toutes les machines").assertExists()
            // An agent already allowed here stays allowed: finishing never revokes it.
            compose.onNodeWithText("Déjà autorisé sur cette machine").assertExists()
            compose.onNode(isOn() and hasText("Agent autorisé")).assertIsNotEnabled()
            compose.onNodeWithText("Plus tard").assertExists()
            // An agent of another execution backend cannot run on this VM node.
            compose.onNode(isOff() and hasText("Agent natif")).assertIsNotEnabled()
            compose
                .onNodeWithText("Agent en exécution native : réservé aux machines natives")
                .assertExists()
            compose.onNodeWithText("Agent test").performScrollTo().performClick()
            // Another window grants an agent meanwhile; the next refresh brings it in.
            grantedElsewhere = true
            compose.onNode(isOff() and hasText("Agent tardif")).assertIsEnabled()
            repeat(6) {
                compose.mainClock.advanceTimeBy(2_000)
                elapse(2_000)
                compose.waitForIdle()
            }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Déjà autorisé sur cette machine")
                    .fetchSemanticsNodes()
                    .size == 2
            }
            compose.onNode(isOn() and hasText("Agent tardif")).assertIsNotEnabled()
            compose.onNodeWithText("Terminer").performScrollTo().performClick()
            compose.waitUntil(10000) {
                writes.any {
                    it.first ==
                        "/api/installations/fixture/api/nodes/f65d5a2a-81d0-5580-bfa4-7ec33313e328/agents"
                } &&
                    compose
                        .onAllNodesWithText("Qui peut utiliser « Nouvelle node » ?")
                        .fetchSemanticsNodes()
                        .isEmpty()
            }
            // Only the newly chosen agent is sent, as a grant: the agents already allowed here,
            // including the one allowed meanwhile, are never revoked.
            val grant =
                writes
                    .first {
                        it.first ==
                            "/api/installations/fixture/api/nodes/f65d5a2a-81d0-5580-bfa4-7ec33313e328/agents"
                    }
                    .second
            assertEquals(
                listOf("d3153f9f-724b-59c3-9614-ab78f231c4d3"),
                grant["agentIds"]!!.jsonArray.map { it.jsonPrimitive.content },
            )
            assertEquals(true, grant["add"]?.jsonPrimitive?.booleanOrNull)
        }
    }
}

private class ImeAnimationReadiness :
    WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
    private val runningIme = mutableSetOf<WindowInsetsAnimationCompat>()

    fun hidden(insets: WindowInsetsCompat?): Boolean =
        runningIme.isEmpty() &&
            insets != null &&
            !insets.isVisible(WindowInsetsCompat.Type.ime()) &&
            insets.getInsets(WindowInsetsCompat.Type.ime()).bottom == 0

    override fun onPrepare(animation: WindowInsetsAnimationCompat) {
        if (animation.typeMask and WindowInsetsCompat.Type.ime() != 0) {
            runningIme += animation
        }
    }

    override fun onProgress(
        insets: WindowInsetsCompat,
        runningAnimations: MutableList<WindowInsetsAnimationCompat>,
    ): WindowInsetsCompat = insets

    override fun onEnd(animation: WindowInsetsAnimationCompat) {
        runningIme -= animation
    }
}
