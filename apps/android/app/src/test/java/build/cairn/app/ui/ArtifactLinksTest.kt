package build.cairn.app.ui

import android.app.Application
import android.content.ClipboardManager
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.testing.*
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.*
import org.junit.*
import org.junit.Assert.*
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ArtifactLinksTest {
    @get:Rule val compose = createComposeRule()

    @Before
    fun initializeWork() {
        WorkManagerTestInitHelper.initializeTestWorkManager(
            ApplicationProvider.getApplicationContext<Application>(),
            Configuration.Builder().setExecutor(SynchronousExecutor()).build(),
        )
    }

    @After fun closeWork() = WorkManagerTestInitHelper.closeWorkDatabase()

    @Test
    fun confirmSingleSelectionAndClear() {
        val vm =
            CairnViewModel(
                ApplicationProvider.getApplicationContext<Application>(),
                MemoryVault(),
                beaconOrigin = "",
            )
        compose.checkArtifactDeletion(vm)
    }

    @Test
    fun `older artifact links load authenticated metadata and open the native preview`() {
        MockWebServer().use { server ->
            val paths = CopyOnWriteArrayList<String>()
            val public = AtomicBoolean(false)
            val deleted = AtomicBoolean(false)
            val file =
                Deliverable(
                    id = "file",
                    chatId = "older",
                    key = "notes",
                    name = "notes.md",
                    kind = "markdown",
                    mediaType = "text/markdown",
                )
            val sibling = file.copy(id = "sibling", key = "appendix", name = "appendix.md")
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!
                        if (path.startsWith("/api/installations/fixture/api/chats/")) {
                            paths.add(path)
                            if (request.getHeader("Cookie") != "cairn_session=fixture")
                                return MockResponse()
                                    .setResponseCode(401)
                                    .setBody("{\"error\":\"Missing session\"}")
                        }
                        if (
                            path ==
                                "/api/installations/fixture/api/chats/older/artifacts/file/visibility"
                        ) {
                            assertEquals("PUT", request.method)
                            assertEquals("fixture", request.getHeader("X-CSRF-Token"))
                            public.set(request.body.readUtf8().contains("public"))
                        }
                        val body =
                            when (path) {
                                "/api/installations/fixture/api/chats/older/artifacts/file?metadata=1",
                                "/api/installations/fixture/api/chats/older/artifacts/file/visibility" ->
                                    wireJson.encodeToString(
                                        file.copy(
                                            visibility = if (public.get()) "public" else "private",
                                            publicUrl =
                                                if (public.get())
                                                    server
                                                        .url(
                                                            "/api/installations/fixture/api/public/artifacts/public-fixture"
                                                        )
                                                        .toString()
                                                else null,
                                        )
                                    )
                                "/api/installations" -> beaconInstallationsFixture()
                                "/api/account/session" ->
                                    return MockResponse()
                                        .setHeader(
                                            "Set-Cookie",
                                            "cairn_session=fixture; Path=/; HttpOnly",
                                        )
                                        .setBody(beaconAccountFixture("fixture"))
                                "/api/installations/fixture/api/chats/older/artifacts" ->
                                    wireJson.encodeToString(
                                        if (deleted.get()) listOf(sibling)
                                        else listOf(file, sibling)
                                    )
                                "/api/installations/fixture/api/chats/older/artifacts/file?download=1" ->
                                    "Document conservé depuis un ancien run."
                                "/api/installations/fixture/api/chats/older/artifacts/sibling?download=1" ->
                                    "Annexe du même run."
                                "/api/installations/fixture/api/agents" ->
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
                                                    name = "Cairn",
                                                )
                                            )
                                        )
                                    )
                                "/api/installations/fixture/api/overview" -> "{}"
                                "/api/installations/fixture/api/codex/models" ->
                                    """{"connected":true,"models":[]}"""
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
                        return MockResponse().setBody(body).apply {
                            if (path.endsWith("?download=1"))
                                setBodyDelay(200, java.util.concurrent.TimeUnit.MILLISECONDS)
                        }
                    }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = "",
                )
            compose.setContent {
                val state by vm.state.collectAsStateWithLifecycle()
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(server.url("/").toString())
                }
                CairnTheme {
                    if (state.agents.isNotEmpty())
                        ArtifactLinkHost(vm, emptyList()) {
                            val open = LocalArtifactLinks.current
                            TextButton(
                                onClick = {
                                    assertTrue(
                                        open(
                                            "/api/installations/fixture/api/chats/older/artifacts/file?download=1"
                                        )
                                    )
                                }
                            ) {
                                Text("Ouvrir le document")
                            }
                        }
                }
            }
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Ouvrir le document").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Ouvrir le document").performClick()
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("notes.md").fetchSemanticsNodes().isNotEmpty()
            }
            // Receiving the request precedes loading the document and enabling save.
            compose.waitUntil(15000) {
                paths.contains(
                    "/api/installations/fixture/api/chats/older/artifacts/file?download=1"
                ) &&
                    compose
                        .onAllNodes(hasContentDescription("Enregistrer") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
            }
            compose.onNodeWithContentDescription("Enregistrer").assertIsEnabled()
            compose.onNodeWithContentDescription("Lien public").performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(hasText("Activer le lien public") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Activer le lien public").assertIsEnabled().performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Lien public activé").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Copier le lien").performClick()
            val clipboard =
                ApplicationProvider.getApplicationContext<Application>()
                    .getSystemService(ClipboardManager::class.java)
            assertEquals(
                server
                    .url("/api/installations/fixture/api/public/artifacts/public-fixture")
                    .toString(),
                clipboard.primaryClip!!.getItemAt(0).text.toString(),
            )
            compose.onNodeWithText("Partager le lien").assertIsEnabled()
            compose.onNodeWithText("Désactiver le lien public").performClick()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Fichier privé").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Fermer", useUnmergedTree = true).performClick()
            compose.onNodeWithTag("artifact-pager").performTouchInput { swipeLeft() }
            compose.waitUntil(10000) {
                paths.contains(
                    "/api/installations/fixture/api/chats/older/artifacts/sibling?download=1"
                )
            }
            compose.onNodeWithText("appendix.md").assertExists()
            compose.onNodeWithText("2 / 2").assertExists()
            compose.onNodeWithContentDescription("Fermer le fichier").performClick()
            assertEquals(
                listOf(
                    "/api/installations/fixture/api/chats/older/artifacts",
                    "/api/installations/fixture/api/chats/older/artifacts/file?download=1",
                ),
                paths.take(2),
            )
            deleted.set(true)
            compose.onNodeWithText("Ouvrir le document").performClick()
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Ce fichier n’est plus disponible. Il a pu être supprimé.")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithTag("artifact-pager").assertDoesNotExist()
        }
    }
}
