package build.cairn.app.ui

import android.app.Application
import android.graphics.Bitmap
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.job
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/**
 * Skill bundles against a local fixture API: library cards, the workbench tree and editors, one
 * batched save, conflicts, plugin source updates, imports and read-only members.
 */
abstract class SkillWorkbenchCases {
    protected open fun capture(name: String) {}

    @get:Rule val compose = createComposeRule()

    private val api = "/api/installations/fixture/api"

    private val skillMarkdown =
        """
        ---
        name: review
        description: Relire une branche, lancer les vérifications et rédiger un compte rendu clair.
        ---

        # Revue de code

        1. Lire `references/guide.md` pour les conventions.
        2. Lancer `scripts/check.sh` depuis la racine du dépôt.
        3. Résumer les risques et les suites à donner.
        """
            .trimIndent() + "\n"

    private val checkScript =
        """
        #!/bin/sh
        set -eu
        # Vérifie le format puis lance la suite de tests.
        cargo fmt --all --check
        cargo test --workspace --quiet
        echo "Revue prête"
        """
            .trimIndent() + "\n"

    private val lintScript =
        """
        import subprocess
        import sys

        result = subprocess.run(["ruff", "check", "."], check=False)
        sys.exit(result.returncode)
        """
            .trimIndent() + "\n"

    private val guide = "# Guide\n\nPréférez des commits courts et des messages explicites.\n"
    private val logo: ByteArray = Base64.getDecoder().decode(CAIRN_PNG)

    private val contents =
        mapOf(
            "SKILL.md" to skillMarkdown.toByteArray(),
            "scripts/check.sh" to checkScript.toByteArray(),
            "scripts/lint.py" to lintScript.toByteArray(),
            "references/guide.md" to guide.toByteArray(),
            "assets/logo.png" to logo,
            "old.md" to "Ancienne note\n".toByteArray(),
        )

    private fun files(paths: Map<String, ByteArray>, executables: Set<String>) =
        paths.map { (path, bytes) ->
            SkillFile(
                path = path,
                size = bytes.size.toLong(),
                executable = path in executables,
                text = path != "assets/logo.png",
            )
        }

    private val reviewBundle =
        SkillBundle(
            scope = "global",
            name = "review",
            revision = "4f1c0d2e9a7b",
            files = files(contents, setOf("scripts/check.sh")),
            limits = SkillLimits(),
        )

    private val pdfSource =
        SkillSource(
            pluginId = "github",
            source = "repository",
            instance = "acct",
            label = "anthropics/skills",
            location =
                buildJsonObject {
                    put("repository", "anthropics/skills")
                    put("ref", "main")
                },
            url = "https://github.com/anthropics/skills/tree/9b1e2c4d5f60718293a4/skills/pdf",
            folder = "skills/pdf",
            version = "9b1e2c4d5f60718293a4",
            importedAt = 1791976037271,
            modified = true,
        )

    /** A plugin with a skill source, as `GET /plugins` lists it. */
    private val catalog =
        PluginCatalog(
            packages =
                listOf(
                    PluginEntry(
                        id = "github",
                        builtin = true,
                        active = "1.0.0",
                        manifest =
                            PluginManifest(
                                id = "github",
                                name = "GitHub",
                                instances =
                                    PluginInstances(singular = "Account", plural = "Accounts"),
                                skillSources =
                                    listOf(
                                        PluginSkillSource(
                                            name = "repository",
                                            title = "GitHub repository",
                                            description =
                                                "A public or private repository this account can read.",
                                            fields =
                                                (listOf(
                                                        PluginSetting(
                                                            "repository",
                                                            "Repository",
                                                            required = true,
                                                            placeholder = "owner/name",
                                                        ),
                                                        PluginSetting(
                                                            "ref",
                                                            "Branch, tag or commit",
                                                        ),
                                                    ))
                                                    .map {
                                                        wireJson.encodeToJsonElement(
                                                            PluginSetting.serializer(),
                                                            it,
                                                        )
                                                    },
                                        )
                                    ),
                                version = "1.0.0",
                                apiVersion = 2,
                                capabilities = emptyList(),
                            ),
                        status = "active",
                        setup = null,
                        versions = emptyList(),
                    )
                ),
            connections =
                listOf(
                    PluginConnection(
                        id = "acct",
                        pluginId = "github",
                        name = "octo",
                        settings = kotlinx.serialization.json.JsonObject(emptyMap()),
                        status = PluginStatus(),
                        usage = PluginUsage(),
                        enabled = true,
                    )
                ),
            capabilities = emptyList(),
        )

    private val pdfBundle =
        SkillBundle(
            scope = "global",
            name = "pdf-tools",
            revision = "77aa01",
            files =
                listOf(
                    SkillFile(path = "SKILL.md", size = 120),
                    SkillFile(path = "scripts/extract.py", size = 640, executable = true),
                    SkillFile(path = "reference.md", size = 2048),
                ),
            source = pdfSource,
            limits = SkillLimits(),
        )

    private val skills =
        listOf(
            Skill(
                name = "review",
                description =
                    "Relire une branche, lancer les vérifications et rédiger un compte rendu clair.",
                files = 6,
                bytes = contents.values.sumOf { it.size }.toLong(),
                executables = 1,
            ),
            Skill(
                name = "pdf-tools",
                description = "Extraire du texte et des tableaux depuis des PDF.",
                files = 3,
                bytes = 2808,
                executables = 1,
                source = pdfSource,
            ),
            Skill(
                name = "release-notes",
                description = "Rédiger les notes de version à partir des commits.",
                scope = "46d045dd-9bce-51e3-8a99-65aa9384efc9",
                files = 1,
                bytes = 900,
            ),
        )

    private class Fixture {
        val batches = CopyOnWriteArrayList<Pair<String, JsonObject>>()
        var saveGate: java.util.concurrent.CountDownLatch? = null
        var deleteGate: java.util.concurrent.CountDownLatch? = null
        @Volatile var deleteStarted = false
        val referenceReads = java.util.concurrent.atomic.AtomicInteger()
        var oldReferenceGate: java.util.concurrent.CountDownLatch? = null
        var newReferenceGate: java.util.concurrent.CountDownLatch? = null
        @Volatile var referenceUpdated = false
        var sourceGate: java.util.concurrent.CountDownLatch? = null
        @Volatile var failPdfLoad = false
        var image: ByteArray? = null
        val imports = CopyOnWriteArrayList<JsonObject>()
        var importGate: java.util.concurrent.CountDownLatch? = null
        val updates = CopyOnWriteArrayList<JsonObject>()
        @Volatile var conflict = false
        @Volatile var bundleLoads = 0
        /** What the server lists as agents; null refuses. */
        @Volatile var agents: List<Agent>? = emptyList()
        /** Listed from the second read on, as if added elsewhere. */
        @Volatile var addedLater: Skill? = null
        /** What the server holds without its SKILL.md, or with one that is not text. */
        @Volatile var bundle: SkillBundle? = null
        val skillReads = java.util.concurrent.atomic.AtomicInteger()
    }

    private val reviewer =
        Agent(
            id = "0b9f3a52-6c1e-4a7d-9f58-2d1c7e4b8a90",
            name = "Relecteur",
            createdAt = 0,
            revision = "r",
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            access =
                build.cairn.contracts.AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    mcps = null,
                    skills = null,
                    projects = null,
                ),
        )

    private fun skillDispatcher(fixture: Fixture, role: String) =
        object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.path!!.substringBefore('?')
                val query = request.requestUrl?.queryParameter("path")
                fun json(value: String) = MockResponse().setBody(value)
                return when {
                    path == "/api/installations" ->
                        json(
                            """[{"id":"fixture","name":"Installation de test","role":"$role","online":true}]"""
                        )
                    path == "/api/account/session" ->
                        json(
                            """{"authenticated":true,"csrf":"fixture","account":{"id":"a","email":"owner@example.test"},"installations":[{"id":"fixture","name":"Installation de test","role":"$role","online":true}]}"""
                        )
                    path == "$api/skills" -> {
                        val later =
                            fixture.addedLater.takeIf {
                                fixture.skillReads.incrementAndGet() > 1
                            }
                        json(wireJson.encodeToString(skills + listOfNotNull(later)))
                    }
                    path == "$api/skills/global/review" && request.method == "DELETE" -> {
                        fixture.deleteStarted = true
                        fixture.deleteGate?.await(60, java.util.concurrent.TimeUnit.SECONDS)
                        json("""{"deleted":true}""")
                    }
                    path == "$api/projects" ->
                        json(
                            wireJson.encodeToString(
                                build.cairn.contracts.ListProjectsOutput(
                                    listOf(Project("46d045dd-9bce-51e3-8a99-65aa9384efc9", "Cairn"))
                                )
                            )
                        )
                    path == "$api/skills/global/review/bundle" && request.method == "GET" -> {
                        fixture.bundleLoads++
                        json(wireJson.encodeToString(fixture.bundle ?: reviewBundle))
                    }
                    path == "$api/skills/global/review/file" -> {
                        val binary = query == "assets/logo.png"
                        val bytes = fixture.image?.takeIf { binary } ?: contents.getValue(query!!)
                        json(
                            wireJson.encodeToString(
                                SkillFileContent(
                                    content =
                                        if (binary) Base64.getEncoder().encodeToString(bytes)
                                        else String(bytes),
                                    encoding = if (binary) "base64" else "utf-8",
                                    size = bytes.size.toLong(),
                                    executable = query == "scripts/check.sh",
                                )
                            )
                        )
                    }
                    path.endsWith("/bundle") && request.method == "POST" -> {
                        val body = wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                        fixture.batches += path to body
                        fixture.saveGate?.await(60, java.util.concurrent.TimeUnit.SECONDS)
                        if (fixture.conflict)
                            MockResponse()
                                .setResponseCode(409)
                                .setBody("""{"error":"Le skill a changé."}""")
                        else
                            json(
                                wireJson.encodeToString(
                                    if (path.contains("/review/"))
                                        reviewBundle.copy(
                                            revision = "rev-2",
                                            files =
                                                files(
                                                    contents - "old.md" - "references/guide.md" +
                                                        ("docs/guide.md" to guide.toByteArray()) +
                                                        ("references/checklist.md" to
                                                            "- [ ] Tests\n".toByteArray()),
                                                    setOf("scripts/check.sh", "scripts/lint.py"),
                                                ),
                                        )
                                    else
                                        SkillBundle(
                                            scope = "global",
                                            name = "release-checklist",
                                            revision = "new-1",
                                            files =
                                                listOf(SkillFile(path = "SKILL.md", size = 140)),
                                            limits = SkillLimits(),
                                        )
                                )
                            )
                    }
                    path == "$api/skills/global/pdf-tools/bundle" ->
                        if (fixture.failPdfLoad)
                            MockResponse()
                                .setResponseCode(404)
                                .setBody("""{"error":"Reload failed"}""")
                        else json(wireJson.encodeToString(pdfBundle))
                    path == "$api/skills/global/pdf-tools/file" -> {
                        if (query == "reference.md") {
                            val content =
                                if (fixture.referenceUpdated) "Updated reference"
                                else "Old reference"
                            val index = fixture.referenceReads.incrementAndGet()
                            (if (index == 1) fixture.oldReferenceGate else fixture.newReferenceGate)
                                ?.await(60, java.util.concurrent.TimeUnit.SECONDS)
                            json(
                                wireJson.encodeToString(
                                    SkillFileContent(
                                        content = content,
                                        size = content.length.toLong(),
                                    )
                                )
                            )
                        } else
                            json(
                                """{"content":"---\nname: pdf-tools\ndescription: Extraire du texte et des tableaux depuis des PDF.\n---\n\n# PDF\n","encoding":"utf-8","size":120,"executable":false}"""
                            )
                    }
                    path == "$api/skills/global/pdf-tools/source" -> {
                        fixture.sourceGate?.await(60, java.util.concurrent.TimeUnit.SECONDS)
                        json(wireJson.encodeToString(sourceStatus))
                    }
                    path == "$api/skills/global/pdf-tools/source/update" -> {
                        fixture.referenceUpdated = true
                        fixture.updates +=
                            wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                        json(
                            wireJson.encodeToString(
                                pdfBundle.copy(
                                    revision = "88bb02",
                                    source =
                                        pdfSource.copy(version = "c0ffee1234567", modified = false),
                                )
                            )
                        )
                    }
                    path == "$api/skills/import" -> {
                        val body = wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                        fixture.imports += body
                        fixture.importGate?.await(60, java.util.concurrent.TimeUnit.SECONDS)
                        if (body["folder"] == null)
                            json(
                                """{"imported":null,"candidates":["skills/pdf","skills/docx","skills/xlsx"]}"""
                            )
                        else
                            json(
                                """{"imported":${wireJson.encodeToString(pdfBundle)},"candidates":[]}"""
                            )
                    }
                    path == "$api/agents" ->
                        fixture.agents?.let {
                            json(
                                wireJson.encodeToString(build.cairn.contracts.ListAgentsOutput(it))
                            )
                        } ?: MockResponse().setResponseCode(503).setBody("{}")
                    path == "$api/plugins" -> json(wireJson.encodeToString(catalog))
                    path == "$api/overview" -> json(installationOverviewFixture())
                    path == "$api/usable-agents" -> json("""{"agentIds":[]}""")
                    path.endsWith("/models") -> json("""{"connected":true,"models":[]}""")
                    else -> json(emptyCollectionBody(request.requestUrl?.encodedPath))
                }
            }
        }

    private val sourceStatus =
        SkillSourceStatus(
            source = pdfSource,
            latest =
                SkillSourceVersion(
                    version = "c0ffee1234567",
                    message = "Extract tables with pdfplumber\n\nDetails",
                    date = "2026-10-12T09:30:00Z",
                ),
            current = false,
            changes =
                listOf(
                    SkillSourceChange(
                        path = "scripts/extract.py",
                        status = "modified",
                        lines =
                            listOf(
                                SkillDiffLine(kind = "gap", text = "12 lignes inchangées"),
                                SkillDiffLine(kind = "context", text = "def extract(path):"),
                                SkillDiffLine(
                                    kind = "removed",
                                    text = "    return pdftotext(path)",
                                ),
                                SkillDiffLine(
                                    kind = "added",
                                    text = "    with pdfplumber.open(path) as pdf:",
                                ),
                                SkillDiffLine(
                                    kind = "added",
                                    text =
                                        "        return [page.extract_tables() for page in pdf.pages]",
                                ),
                                SkillDiffLine(kind = "context", text = ""),
                                SkillDiffLine(kind = "gap", text = "40 lignes inchangées"),
                            ),
                    ),
                    SkillSourceChange(
                        path = "reference.md",
                        status = "added",
                        lines =
                            listOf(
                                SkillDiffLine(kind = "added", text = "# Tables"),
                                SkillDiffLine(
                                    kind = "added",
                                    text = "Use `extract_tables` for grids.",
                                ),
                            ),
                    ),
                    SkillSourceChange(
                        path = "assets/sample.pdf",
                        status = "removed",
                        binary = true,
                    ),
                ),
        )

    private val openedAgents = CopyOnWriteArrayList<String>()

    private var keyboard: androidx.compose.ui.platform.SoftwareKeyboardController? = null
    private lateinit var vm: CairnViewModel
    private lateinit var workbench: SkillWorkbenchModel

    private fun launch(
        fixture: Fixture,
        role: String = "owner",
        dark: Boolean = false,
        shownState: (Workspace) -> Workspace = { it },
        systemBar: androidx.compose.ui.unit.Dp = 0.dp,
    ): MockWebServer {
        val server = MockWebServer()
        server.dispatcher = skillDispatcher(fixture, role)
        server.start()
        vm =
            CairnViewModel(
                ApplicationProvider.getApplicationContext<Application>(),
                MemoryVault(),
                beaconOrigin = "",
            )
        compose.setContent {
            keyboard = androidx.compose.ui.platform.LocalSoftwareKeyboardController.current
            val state by vm.state.collectAsStateWithLifecycle()
            LaunchedEffect(Unit) {
                vm.state.first { it.ready }
                vm.connect(server.url("/").toString())
            }
            CairnTheme(if (dark) "dark" else "light") {
                // Like the app scaffold: background colour and matching content colour.
                androidx.compose.material3.Surface(
                    Modifier.fillMaxSize().systemBarsPadding().imePadding(),
                    color = MaterialTheme.colorScheme.background,
                ) {
                    if (state.session.authenticated && state.skills.isNotEmpty())
                        CompositionLocalProvider(LocalChatBottomInset provides systemBar) {
                            SkillsScreen(vm, shownState(state), openAgent = { openedAgents += it })
                            workbench = viewModel<SkillWorkbenchModel>(key = "skill-workbench")
                        }
                }
            }
        }
        shown(hasTestTag("skill-card-global-review"), 20000)
        return server
    }

    /** A timeout reports the screen (the sheet is its own root), so a device failure says why. */
    private fun shown(matcher: SemanticsMatcher, timeout: Long = 15000) {
        try {
            compose.waitUntil(timeout) {
                compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
            }
        } catch (e: ComposeTimeoutException) {
            val roots = compose.onAllNodes(isRoot())
            val screen =
                (0 until roots.fetchSemanticsNodes().size).joinToString("\n") {
                    roots[it].printToString()
                }
            throw AssertionError("${matcher.description} not shown after $timeout ms\n$screen", e)
        }
    }

    private fun gone(matcher: SemanticsMatcher) =
        compose.waitUntil(15000) { compose.onAllNodes(matcher).fetchSemanticsNodes().isEmpty() }

    /** Waits for the tree, then scrolls the row of [path] into view. */
    private fun treeRow(path: String): SemanticsNodeInteraction {
        shown(hasTestTag("skill-files"))
        val row = hasTestTag("skill-file-$path") or hasTestTag("skill-folder-$path")
        compose.waitUntil(15000) {
            runCatching { compose.onNodeWithTag("skill-files").performScrollToNode(row) }.isSuccess
        }
        return compose.onNode(row)
    }

    private fun hideKeyboard() {
        compose.runOnIdle { keyboard?.hide() }
        compose.waitForIdle()
    }

    /** Opens a skill on its files. */
    private fun openSkill(card: String) {
        compose.onNodeWithTag("skill-card-$card").performScrollTo().performClick()
        shown(hasTestTag("skill-workbench"))
        showTab("Fichiers")
    }

    private fun showTab(label: String) {
        val tab =
            hasText(label, substring = true) and
                SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)
        shown(tab)
        compose.onNode(tab).performClick()
    }

    private fun addSkill(choice: String) {
        compose.onNodeWithTag("skill-add").performClick()
        shown(hasTestTag(choice))
        compose.onNodeWithTag(choice).performClick()
    }

    private fun openFile(path: String) {
        treeRow(path).performClick()
        shown(hasTestTag("skill-editor"))
    }

    private fun backToFiles() {
        compose.onNodeWithContentDescription("Retour").performClick()
        shown(hasTestTag("skill-files"))
    }

    private fun fileActions(path: String) {
        treeRow(path)
        compose
            .onNodeWithContentDescription("Actions pour ${path.substringAfterLast('/')}")
            .performClick()
        shown(hasTestTag("skill-file-actions"))
    }

    /** Capture the request's client job while blocked, before a new draft starts its own reads. */
    private fun gatedWorkbenchJob(start: () -> Unit): Job {
        val scope = workbench.viewModelScope.coroutineContext.job
        val existing = scope.children.toSet()
        start()
        return scope.children.single { it !in existing }
    }

    // The response resumes the client on the main looper, which Robolectric pauses.
    private fun waitForClient(condition: () -> Boolean) =
        compose.waitUntil(15000) { compose.runOnIdle(condition) }

    @Test
    fun delayedDeletionDoesNotCloseTheNextSkillDraft() {
        val gate = java.util.concurrent.CountDownLatch(1)
        val fixture = Fixture().apply { deleteGate = gate }
        launch(fixture).use {
            try {
                openSkill("global-review")
                shown(hasTestTag("skill-workbench"))
                compose.onNodeWithContentDescription("Plus d’actions").performClick()
                compose.onNodeWithText("Supprimer le skill").performClick()
                compose.onNodeWithText("Confirmer").performClick()
                compose.waitUntil(15000) { fixture.deleteStarted }
                compose.onNodeWithContentDescription("Retour").performClick()
                shown(hasTestTag("skill-card-global-pdf-tools"))
                openSkill("global-pdf-tools")
                openFile("SKILL.md")
                shown(hasText("# PDF", substring = true))
                val edited =
                    "---\nname: pdf-tools\ndescription: Draft B\n---\nB survives deletion\n"
                compose.onNodeWithTag("skill-code-editor").performTextReplacement(edited)

                // Deletion runs in vm.perform, which clears busy after the close callback.
                assertTrue(vm.state.value.busy)
                gate.countDown()
                waitForClient { !vm.state.value.busy }
                assertNull(vm.state.value.error)
                compose
                    .onNodeWithTag("skill-code-editor")
                    .assertTextContains("B survives deletion", substring = true)
            } finally {
                gate.countDown()
            }
        }
    }

    @Test
    fun replacingADeletedFolderWithAFileKeepsBothTreeRowsUsable() {
        launch(Fixture()).use {
            openSkill("global-review")
            shown(hasTestTag("skill-files"))
            fileActions("scripts")
            compose.onNodeWithText("Supprimer le dossier").performClick()
            gone(hasTestTag("skill-file-actions"))
            compose.onNodeWithContentDescription("Nouveau fichier").performClick()
            compose.onNodeWithTag("skill-path-field").performTextReplacement("scripts")
            compose.onNodeWithTag("skill-path-confirm").performClick()
            shown(hasTestTag("skill-editor"))
            backToFiles()
            compose
                .onNodeWithTag("skill-files")
                .performScrollToNode(hasTestTag("skill-file-scripts"))
            compose.onNodeWithTag("skill-file-scripts").assertExists()
            compose.onNodeWithTag("skill-folder-scripts").assertExists()
            compose.onNodeWithTag("skill-save").assertIsEnabled()
        }
    }

    @Test
    fun savingMakesFileMutationsUnavailableUntilTheResponse() {
        val gate = java.util.concurrent.CountDownLatch(1)
        val fixture = Fixture().apply { saveGate = gate }
        launch(fixture).use {
            try {
                openSkill("global-review")
                openFile("SKILL.md")
                shown(hasText(skillMarkdown.trimEnd(), substring = true))
                compose
                    .onNodeWithTag("skill-code-editor")
                    .performTextReplacement(skillMarkdown + "More instructions\n")
                backToFiles()
                compose.onNodeWithTag("skill-save").performClick()
                compose.waitUntil(15000) { fixture.batches.size == 1 }
                compose.onNodeWithTag("skill-save").assertIsNotEnabled()
                compose.onNodeWithContentDescription("Nouveau fichier").assertDoesNotExist()
                compose
                    .onNodeWithContentDescription("Ajouter depuis l’appareil")
                    .assertDoesNotExist()
                treeRow("old.md")
                compose.onNodeWithContentDescription("Actions pour old.md").assertDoesNotExist()
            } finally {
                gate.countDown()
            }
            shown(hasContentDescription("Nouveau fichier"))
        }
    }

    @Test
    fun delayedSaveDoesNotReopenAnAbandonedSkillOrOverwriteTheNextDraft() {
        val gate = java.util.concurrent.CountDownLatch(1)
        val fixture = Fixture().apply { saveGate = gate }
        launch(fixture).use {
            try {
                openSkill("global-review")
                openFile("SKILL.md")
                shown(hasText(skillMarkdown.trimEnd(), substring = true))
                compose
                    .onNodeWithTag("skill-code-editor")
                    .performTextReplacement(skillMarkdown + "A draft\n")
                val save = gatedWorkbenchJob {
                    compose.onNodeWithTag("skill-save").performClick()
                    compose.waitUntil(15000) { fixture.batches.size == 1 }
                }
                hideKeyboard()
                backToFiles()
                compose.onNodeWithContentDescription("Retour").performClick()
                shown(hasText("Abandonner les modifications ?"))
                compose.onNodeWithText("Abandonner", substring = false).performClick()
                shown(hasTestTag("skill-card-global-pdf-tools"))
                openSkill("global-pdf-tools")
                openFile("SKILL.md")
                shown(hasText("# PDF", substring = true))
                val edited = "---\nname: pdf-tools\ndescription: Draft B\n---\nB stays here\n"
                compose.onNodeWithTag("skill-code-editor").performTextReplacement(edited)

                assertTrue(save.isActive)
                gate.countDown()
                waitForClient { save.isCompleted }
                assertFalse(save.isCancelled)
                compose
                    .onNodeWithTag("skill-code-editor")
                    .assertTextContains("B stays here", substring = true)
                compose.onNodeWithText("pdf-tools", substring = false).assertExists()
            } finally {
                gate.countDown()
            }
        }
    }

    @Test
    fun membersCanReadSourceMetadataWithoutOwnerOnlyActions() {
        launch(Fixture(), role = "member").use {
            openSkill("global-pdf-tools")
            shown(hasTestTag("skill-source-chip"))
            compose.onNodeWithTag("skill-source-chip").performClick()
            shown(hasTestTag("skill-source-sheet"))
            shown(hasText("anthropics/skills", substring = false))
            compose.onNodeWithTag("skill-source-check").assertDoesNotExist()
            compose.onNodeWithTag("skill-source-update").assertDoesNotExist()
        }
    }

    @Test
    fun failedReloadReenablesAnInterruptedSourceCheck() {
        val gate = java.util.concurrent.CountDownLatch(1)
        val fixture = Fixture().apply { sourceGate = gate }
        launch(fixture).use {
            try {
                openSkill("global-pdf-tools")
                shown(hasTestTag("skill-source-chip"))
                compose.onNodeWithTag("skill-source-chip").performClick()
                shown(hasTestTag("skill-source-check"))
                compose.onNodeWithTag("skill-source-check").performClick()
                shown(hasText("Vérification…"))
                compose.onNodeWithContentDescription("Fermer la source").performClick()
                gone(hasTestTag("skill-source-sheet"))

                fixture.failPdfLoad = true
                compose.onNodeWithContentDescription("Plus d’actions").performClick()
                compose.onNodeWithText("Recharger").performClick()
                shown(hasText("Reload failed"))
                compose.onNodeWithTag("skill-source-chip").performClick()
                shown(hasTestTag("skill-source-check") and isEnabled())
            } finally {
                gate.countDown()
            }
        }
    }

    @Test
    fun sourceUpdatesIgnoreFileReadsFromThePrecedingRevision() {
        val oldGate = java.util.concurrent.CountDownLatch(1)
        val newGate = java.util.concurrent.CountDownLatch(1)
        val fixture =
            Fixture().apply {
                oldReferenceGate = oldGate
                newReferenceGate = newGate
            }
        launch(fixture).use {
            try {
                openSkill("global-pdf-tools")
                val oldRead = gatedWorkbenchJob {
                    openFile("reference.md")
                    compose.waitUntil(15000) { fixture.referenceReads.get() == 1 }
                }
                backToFiles()
                compose.onNodeWithTag("skill-source-chip").performClick()
                shown(hasTestTag("skill-source-check"))
                compose.onNodeWithTag("skill-source-check").performClick()
                shown(hasTestTag("skill-source-update"))
                compose.onNodeWithTag("skill-source-update").performScrollTo().performClick()
                shown(hasTestTag("skill-source-update-confirm"))
                compose.onNodeWithTag("skill-source-update-confirm").performClick()
                gone(hasTestTag("skill-source-sheet"))
                openFile("reference.md")
                compose.waitUntil(15000) { fixture.referenceReads.get() == 2 }

                assertTrue(oldRead.isActive)
                oldGate.countDown()
                waitForClient { oldRead.isCompleted }
                assertFalse(oldRead.isCancelled)
                compose.onNodeWithTag("skill-editor").assertExists()
                compose.onNodeWithText("Old reference", substring = true).assertDoesNotExist()
                compose.onNodeWithTag("skill-code-editor").assertDoesNotExist()

                newGate.countDown()
                shown(hasText("Updated reference", substring = true))
                compose
                    .onNodeWithTag("skill-code-editor")
                    .assertTextContains("Updated reference", substring = true)
            } finally {
                oldGate.countDown()
                newGate.countDown()
            }
        }
    }

    @Test
    fun ownerEditsSeveralFilesAndSavesThemInOneBatch() {
        val fixture = Fixture()
        launch(fixture).use {
            compose
                .onNodeWithText(
                    "Relire une branche, lancer les vérifications et rédiger un compte rendu clair."
                )
                .assertExists()
            capture("skills-list")

            compose.onNodeWithTag("skill-card-global-review").performClick()
            shown(hasTestTag("skill-content"))
            // The body is drawn by Markwon; its metadata card is Compose text.
            shown(hasText("description"))
            capture("skill-content")
            showTab("Accès")
            shown(hasTestTag("skill-access"))
            capture("skill-access")
            showTab("Fichiers")
            compose.onNodeWithText("6 fichiers").assertExists()
            treeRow("scripts/check.sh")
            listOf("SKILL.md", "assets", "references", "scripts", "old.md").forEach {
                treeRow(it).assertExists()
            }
            treeRow("SKILL.md")
            compose.onNodeWithTag("skill-save").assertDoesNotExist()
            capture("workbench-tree")

            openFile("scripts/check.sh")
            shown(hasText(checkScript.trimEnd(), substring = true))
            compose.onNodeWithTag("skill-executable").assertIsSelected()
            compose
                .onNodeWithTag("skill-code-editor")
                .performTextReplacement(checkScript + "cargo clippy --quiet\n")
            shown(hasText("modifié"))
            hideKeyboard()
            capture("workbench-script")
            backToFiles()

            openFile("scripts/lint.py")
            shown(hasText("import subprocess", substring = true))
            compose.onNodeWithTag("skill-executable").assertIsNotSelected().performClick()
            compose.onNodeWithTag("skill-executable").assertIsSelected()
            backToFiles()

            openFile("assets/logo.png")
            shown(hasTestTag("skill-image"))
            shown(hasText("192 × 128 px", substring = true))
            capture("workbench-image")
            backToFiles()

            compose.onNodeWithContentDescription("Nouveau fichier").performClick()
            compose.onNodeWithTag("skill-path-field").performTextReplacement("../escape.md")
            compose.onNodeWithTag("skill-path-confirm").assertIsNotEnabled()
            compose
                .onNodeWithTag("skill-path-field")
                .performTextReplacement("references/checklist.md")
            compose.onNodeWithTag("skill-path-confirm").performClick()
            shown(hasTestTag("skill-editor"))
            compose.onNodeWithTag("skill-code-editor").performTextReplacement("- [ ] Tests\n")
            backToFiles()

            fileActions("old.md")
            compose.onNodeWithText("Supprimer").performClick()
            gone(hasTestTag("skill-file-actions"))
            shown(hasText("supprimé"))

            fileActions("references/guide.md")
            compose.onNodeWithText("Renommer ou déplacer").performClick()
            compose.onNodeWithTag("skill-path-field").performTextReplacement("docs/guide.md")
            compose.onNodeWithTag("skill-path-confirm").performClick()
            treeRow("docs/guide.md")
            shown(hasText("déplacé"))
            treeRow("SKILL.md")
            shown(hasText("● 5 modifications"))
            capture("workbench-changes")

            compose.onNodeWithTag("skill-changes").performClick()
            shown(hasText("references/guide.md → docs/guide.md"))
            capture("workbench-changes-sheet")
            compose.onNodeWithText("Suppression de old.md").assertExists()
            compose.onNodeWithContentDescription("Fermer les modifications").performClick()
            gone(hasTestTag("skill-changes-sheet"))

            compose.onNodeWithTag("skill-save").assertIsEnabled().performClick()
            compose.waitUntil(15000) { fixture.batches.size == 1 }
            val (route, batch) = fixture.batches.single()
            assertEquals("$api/skills/global/review/bundle", route)
            assertEquals("4f1c0d2e9a7b", batch["base"]!!.jsonPrimitive.content)
            val changes = batch["changes"]!!.jsonArray.map { it.jsonObject }
            assertEquals(
                listOf("delete", "move", "write", "write", "mode"),
                changes.map { it["op"]!!.jsonPrimitive.content },
            )
            assertEquals("old.md", changes[0]["path"]!!.jsonPrimitive.content)
            assertEquals("references/guide.md", changes[1]["from"]!!.jsonPrimitive.content)
            assertEquals("docs/guide.md", changes[1]["to"]!!.jsonPrimitive.content)
            assertEquals("scripts/check.sh", changes[2]["path"]!!.jsonPrimitive.content)
            assertEquals(
                checkScript + "cargo clippy --quiet\n",
                changes[2]["content"]!!.jsonPrimitive.content,
            )
            assertEquals("true", changes[2]["executable"]!!.jsonPrimitive.content)
            assertEquals("references/checklist.md", changes[3]["path"]!!.jsonPrimitive.content)
            assertEquals("- [ ] Tests\n", changes[3]["content"]!!.jsonPrimitive.content)
            assertEquals("scripts/lint.py", changes[4]["path"]!!.jsonPrimitive.content)
            assertEquals("true", changes[4]["executable"]!!.jsonPrimitive.content)

            gone(hasTestTag("skill-changes"))
            gone(hasText("déplacé"))
            compose.onNodeWithTag("skill-file-old.md").assertDoesNotExist()
            compose.onNodeWithTag("skill-save").assertDoesNotExist()
        }
    }

    @Test
    fun sampledImageReportsOriginalDimensions() {
        val bitmap = Bitmap.createBitmap(4096, 128, Bitmap.Config.ARGB_8888)
        val bytes =
            java.io.ByteArrayOutputStream().use {
                bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
                it.toByteArray()
            }
        bitmap.recycle()
        val fixture =
            Fixture().apply {
                image = bytes
                bundle =
                    reviewBundle.copy(
                        files =
                            files(
                                contents + ("assets/logo.png" to bytes),
                                setOf("scripts/check.sh"),
                            )
                    )
            }
        launch(fixture).use {
            openSkill("global-review")
            openFile("assets/logo.png")
            shown(hasText("4096 × 128 px", substring = true))
        }
    }

    @Test
    fun conflictingSaveExplainsAndReloadsTheLatestVersion() {
        val fixture = Fixture().apply { conflict = true }
        launch(fixture).use {
            openSkill("global-review")
            openFile("SKILL.md")
            shown(hasText("# Revue de code", substring = true))
            compose
                .onNodeWithTag("skill-code-editor")
                .performTextReplacement(skillMarkdown + "\n4. Vérifier la documentation.\n")
            compose.onNodeWithTag("skill-mode-preview").performClick()
            shown(hasTestTag("skill-preview"))
            shown(hasTestTag("skill-save") and isEnabled())
            compose.onNodeWithTag("skill-save").performClick()
            shown(hasTestTag("skill-conflict"))
            compose
                .onNodeWithText("Ce skill a été modifié ailleurs depuis son ouverture.")
                .assertExists()
            capture("workbench-conflict")
            val loads = fixture.bundleLoads
            compose.onNodeWithText("Recharger").performClick()
            compose.waitUntil(15000) { fixture.bundleLoads == loads + 1 }
            gone(hasTestTag("skill-conflict"))
            gone(hasTestTag("skill-save"))
        }
    }

    @Test
    fun menuReloadRequiresConfirmationBeforeDiscardingEdits() {
        val fixture = Fixture()
        launch(fixture).use {
            openSkill("global-review")
            fileActions("old.md")
            compose.onNodeWithText("Supprimer").performClick()
            gone(hasTestTag("skill-file-actions"))
            val loads = fixture.bundleLoads

            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNodeWithText("Recharger").performClick()
            shown(hasText("Abandonner les modifications ?"))
            compose.onNodeWithText("Continuer l’édition").performClick()
            compose.onNodeWithTag("skill-save").assertExists()
            assertEquals(loads, fixture.bundleLoads)

            compose.onNodeWithContentDescription("Plus d’actions").performClick()
            compose.onNodeWithText("Recharger").performClick()
            shown(hasText("Abandonner"))
            compose.onNodeWithText("Abandonner").performClick()
            compose.waitUntil(15000) { fixture.bundleLoads == loads + 1 }
            gone(hasTestTag("skill-save"))
            treeRow("old.md")
        }
    }

    @Test
    fun leavingWithUnsavedChangesAsksBeforeDiscarding() {
        launch(Fixture()).use {
            openSkill("global-review")
            fileActions("old.md")
            compose.onNodeWithText("Supprimer").performClick()
            gone(hasTestTag("skill-file-actions"))
            compose.onNodeWithContentDescription("Retour").performClick()
            shown(hasText("Abandonner les modifications ?"))
            compose.onNodeWithText("Continuer l’édition").performClick()
            compose.onNodeWithTag("skill-workbench").assertExists()
            compose.onNodeWithContentDescription("Restaurer old.md").performClick()
            compose.onNodeWithContentDescription("Retour").performClick()
            shown(hasTestTag("skill-card-global-review"))
        }
    }

    @Test fun pluginSourceShowsTheDiffAndUpdatesFromTheReviewedVersion() = sourceJourney(false)

    @Test fun darkSourceDiffKeepsReadableColours() = sourceJourney(true)

    private fun sourceJourney(dark: Boolean) {
        val fixture = Fixture()
        launch(fixture, dark = dark).use {
            openSkill("global-pdf-tools")
            shown(hasTestTag("skill-source-chip"))
            compose.onNodeWithTag("skill-source-chip").performClick()
            shown(hasTestTag("skill-source-modified"))
            compose.onNodeWithTag("skill-source-check").performClick()
            shown(hasTestTag("skill-source-change-scripts/extract.py"))
            compose.onNodeWithText("Nouvelle version disponible").assertExists()
            compose.onNodeWithText("12 lignes inchangées").assertExists()
            compose.onNodeWithText("    with pdfplumber.open(path) as pdf:").assertExists()
            compose.onNodeWithText("Fichier binaire : le contenu n’est pas comparé.").assertExists()
            capture(if (dark) "source-diff-dark" else "source-diff")
            if (dark) return
            compose.onNodeWithTag("skill-source-update").performScrollTo().performClick()
            shown(hasText("Mettre à jour depuis la source ?"))
            compose.onNodeWithTag("skill-source-update-confirm").performClick()
            compose.waitUntil(15000) { fixture.updates.size == 1 }
            assertEquals("c0ffee1234567", fixture.updates[0]["version"]!!.jsonPrimitive.content)
            assertFalse("commit" in fixture.updates[0])
            assertEquals("77aa01", fixture.updates[0]["base"]!!.jsonPrimitive.content)
            gone(hasTestTag("skill-source-sheet"))
            shown(hasText("anthropics/skills@c0ffee1"))
        }
    }

    @Test
    fun pluginImportLetsTheOwnerChooseAmongSeveralSkills() {
        val gate = java.util.concurrent.CountDownLatch(1)
        val fixture = Fixture().apply { importGate = gate }
        launch(fixture).use {
            addSkill("skill-import")
            shown(hasTestTag("skill-import-sheet"))
            compose.onNodeWithTag("skill-import-plugin").performClick()
            // The source's fields are rendered like instance settings.
            shown(hasText("GitHub repository"))
            compose.onNodeWithTag("skill-import-submit").assertIsNotEnabled()
            compose.onNodeWithText("Repository").performTextInput("anthropics/skills")
            compose.onNodeWithText("Branch, tag or commit").performTextInput("main")
            try {
                compose.onNodeWithTag("skill-import-submit").performScrollTo().performClick()
                compose.waitUntil(15000) { fixture.imports.isNotEmpty() }
                compose.onNodeWithTag("skill-import-archive").assertIsNotEnabled()
                compose.onNodeWithTag("skill-import-path").assertIsNotEnabled()
            } finally {
                gate.countDown()
            }
            shown(hasTestTag("skill-candidate-skills/pdf"))
            compose.onNodeWithTag("skill-import-archive").assertIsEnabled()
            compose.onNodeWithTag("skill-import-path").assertIsEnabled()
            assertNull(fixture.imports[0]["folder"])
            assertEquals("plugin", fixture.imports[0]["source"]!!.jsonPrimitive.content)
            assertEquals("github", fixture.imports[0]["pluginId"]!!.jsonPrimitive.content)
            assertEquals("repository", fixture.imports[0]["skillSource"]!!.jsonPrimitive.content)
            // The package's only account imports.
            assertEquals("acct", fixture.imports[0]["instance"]!!.jsonPrimitive.content)
            compose.onNodeWithTag("skill-import-submit").assertIsNotEnabled()
            compose.onNodeWithTag("skill-candidate-skills/pdf").performScrollTo().performClick()
            hideKeyboard()
            capture("import-candidates")
            compose.onNodeWithTag("skill-import-submit").performScrollTo().performClick()
            compose.waitUntil(15000) { fixture.imports.size == 2 }
            assertEquals("skills/pdf", fixture.imports[1]["folder"]!!.jsonPrimitive.content)
            val location = fixture.imports[1]["location"]!!.jsonObject
            assertEquals("main", location["ref"]!!.jsonPrimitive.content)
            assertEquals("anthropics/skills", location["repository"]!!.jsonPrimitive.content)
            shown(hasTestTag("skill-workbench"))
            showTab("Fichiers")
            treeRow("scripts/extract.py")
        }
    }

    @Test
    fun ownerCreatesANewSkillWithANullBase() {
        val fixture = Fixture()
        launch(fixture).use {
            addSkill("skill-new")
            compose.onNodeWithTag("skill-new-name").performTextInput("Release")
            compose.onNodeWithTag("skill-new-confirm").assertIsNotEnabled()
            compose.onNodeWithTag("skill-new-name").performTextReplacement("review")
            compose.onNodeWithTag("skill-new-confirm").assertIsNotEnabled()
            compose.onNodeWithTag("skill-new-name").performTextReplacement("a".repeat(65))
            compose.onNodeWithTag("skill-new-confirm").assertIsNotEnabled()
            compose.onNodeWithTag("skill-new-name").performTextReplacement("a".repeat(64))
            compose.onNodeWithTag("skill-new-confirm").assertIsEnabled()
            compose.onNodeWithTag("skill-new-name").performTextReplacement("release-checklist")
            compose.onNodeWithTag("skill-new-confirm").performClick()
            treeRow("SKILL.md")
            compose.onNodeWithTag("skill-save").assertIsEnabled().performClick()
            compose.waitUntil(15000) { fixture.batches.size == 1 }
            val (route, batch) = fixture.batches.single()
            assertEquals("$api/skills/global/release-checklist/bundle", route)
            assertEquals(JsonNull, batch["base"])
            val write = batch["changes"]!!.jsonArray.single().jsonObject
            assertEquals("SKILL.md", write["path"]!!.jsonPrimitive.content)
            assertTrue(
                write["content"]!!
                    .jsonPrimitive
                    .content
                    .startsWith("---\nname: release-checklist\n")
            )
            compose.waitUntil(15000) {
                compose.onAllNodesWithText("Global").fetchSemanticsNodes().isNotEmpty() &&
                    compose
                        .onAllNodesWithText("Nouveau skill", substring = true)
                        .fetchSemanticsNodes()
                        .isEmpty()
            }
        }
    }

    @Test
    fun membersBrowseSkillsReadOnly() {
        launch(Fixture(), role = "member").use {
            compose.onNodeWithTag("skill-add").assertDoesNotExist()
            compose.onNodeWithTag("skill-card-global-review").performClick()
            shown(hasTestTag("skill-content"))
            compose.onNodeWithTag("skill-edit").assertDoesNotExist()
            compose.onNodeWithText("Accès").assertDoesNotExist()
            showTab("Fichiers")
            treeRow("scripts/check.sh")
            compose.onNodeWithTag("skill-save").assertDoesNotExist()
            compose.onNodeWithContentDescription("Nouveau fichier").assertDoesNotExist()
            compose.onNodeWithContentDescription("Actions pour old.md").assertDoesNotExist()
            openFile("SKILL.md")
            shown(hasTestTag("skill-preview"))
            backToFiles()
            openFile("scripts/check.sh")
            shown(hasText(checkScript.trimEnd(), substring = true))
            compose.onNodeWithTag("skill-executable").assertIsNotEnabled()
            // A read-only editor must not offer text replacement through accessibility.
            val editor = compose.onNodeWithTag("skill-code-editor")
            editor.assertTextEquals(checkScript)
            editor.performClick()
            editor.assert(!hasSetTextAction()).assertTextEquals(checkScript)
            compose.onNodeWithText("modifié").assertDoesNotExist()
        }
    }

    @Test
    fun openingAnAgentAsksBeforeDroppingEdits() {
        launch(Fixture().apply { agents = listOf(reviewer) }).use {
            openSkill("global-review")
            openFile("scripts/check.sh")
            shown(hasText(checkScript.trimEnd(), substring = true))
            compose.onNodeWithTag("skill-code-editor").performTextReplacement("#!/bin/sh\n")
            hideKeyboard()
            backToFiles()
            showTab("Accès")
            shown(hasText("Relecteur"))
            compose.onNodeWithText("Relecteur").performClick()
            shown(hasText("Abandonner les modifications ?"))
            assertTrue(openedAgents.isEmpty())
            compose.onNodeWithText("Continuer l’édition").performClick()
            gone(hasText("Abandonner les modifications ?"))
            compose.onNodeWithTag("skill-save").assertExists()

            compose.onNodeWithText("Relecteur").performClick()
            shown(hasText("Abandonner"))
            compose.onNodeWithText("Abandonner").performClick()
            shown(hasTestTag("skill-card-global-review"))
            assertEquals(listOf(reviewer.id), openedAgents.toList())
        }
    }

    @Test
    fun agentsThatCannotBeReadAreNotPresentedAsNone() {
        val fixture = Fixture()
        // As when Espace read the skills but never the agents.
        launch(fixture, shownState = { it.copy(agents = emptyList(), agentsLoaded = false) }).use {
            fixture.agents = null
            openSkill("global-review")
            showTab("Accès")
            shown(hasText("Agents indisponibles.", substring = true))
            compose.onNodeWithText("Aucun agent n’a accès à ce skill.").assertDoesNotExist()
        }
    }

    @Test
    fun theSaveBarStaysAboveTheSystemBar() {
        launch(Fixture(), systemBar = 48.dp).use {
            openSkill("global-review")
            fileActions("old.md")
            compose.onNodeWithText("Supprimer").performClick()
            gone(hasTestTag("skill-file-actions"))
            val page = compose.onNodeWithTag("skill-workbench").getUnclippedBoundsInRoot()
            val bar = compose.onNodeWithTag("skill-save-bar").getUnclippedBoundsInRoot()
            val screen = compose.onAllNodes(isRoot()).onFirst().getUnclippedBoundsInRoot()
            assertTrue("$bar in $page", bar.bottom <= page.bottom)
            assertTrue("$bar over $screen", bar.bottom <= screen.bottom - 48.dp)
        }
    }

    @Test
    fun skillsAddedElsewhereAppearAndUnreadOnesAreNotPresentedAsNone() {
        val fixture = Fixture()
        fixture.addedLater = Skill(name = "added-elsewhere", description = "Depuis le web.")
        var unread by mutableStateOf(false)
        launch(
                fixture,
                shownState = {
                    if (unread) it.copy(skills = emptyList(), skillsLoaded = false) else it
                },
            )
            .use {
                shown(hasTestTag("skill-card-global-added-elsewhere"))
                compose.runOnIdle { unread = true }
                gone(hasTestTag("skill-card-global-review"))
                compose.onNodeWithText("Aucun skill").assertDoesNotExist()
                // Nor counted as none in the filters.
                compose.onAllNodesWithText("0").assertCountEquals(0)
            }
    }

    @Test
    fun aSkillWithoutItsInstructionsSaysSoInsteadOfOfferingToLoadThem() {
        val fixture = Fixture()
        fixture.bundle =
            reviewBundle.copy(files = reviewBundle.files.filter { it.path != "SKILL.md" })
        launch(fixture).use {
            openSkill("global-review")
            showTab("Contenu")
            shown(hasText("Le skill doit contenir SKILL.md."))
            compose.onNodeWithText("Charger").assertDoesNotExist()
            showTab("Accès")
            shown(hasText("Le skill doit contenir SKILL.md."))
        }
    }

    @Test
    fun darkWorkbenchRendersTreeAndScript() {
        launch(Fixture(), dark = true).use {
            capture("skills-list-dark")
            openSkill("global-review")
            treeRow("scripts/check.sh")
            capture("workbench-tree-dark")
            openFile("scripts/check.sh")
            shown(hasText(checkScript.trimEnd(), substring = true))
            capture("workbench-script-dark")
        }
    }
}

/** A 192 × 128 PNG: a small cairn at dusk. */
private const val CAIRN_PNG =
    "iVBORw0KGgoAAAANSUhEUgAAAMAAAACACAIAAADS5vE8AAADKElEQVR42u3bIYtUYRjF8ecTGEQEQQRBBEEUQRa0GCwGi6Jlgy4IYlgQEYOWNZlMNpPJZvKjGASjxWQSu65MHNmdvTPve99zzh/+cWAu5/lxYcLUia1toskVExCACEAEIAIQEYAIQCQD6OT1HaLJAYgARAAiABGAiABEACIdQKduPCbp/nx5NeO3A0hSzMEBiCbS6c8IQJ56uhkCkK2ePoYA5KyngyEAmetpbQhA/nqaGqrTN3dp2DYIqNETAihCTztDAAIQgAAEIAIQAYh89TQyBCDeQOsBOnPrOY3ZxgG1eEgAAQhALft27zKAALQSlKMGIABNcdNT0uB6ogFthE5rRgBK0TO4oXZLFnrsDTUds87efhlVUz2LWjz2ZD2t9wSQBqBphjrsWehxNdRnUt5AMnpWZ9RzTwDpAVr2NOOecYBaG0obMxFQO0OBS4YCamEoc8Y6d2cvuY3QSR4wHdA6khgNQHu/f/08uH0oh34GQIjZZADCDZIANCudHEYFHRgBaHQ9xobq/P03fg2oZ5Hf1IUeDAEIQADK0ONniDcQegAEIADxKwxAGIrT8w/Qhe23rg2lx3VkZ0CDMPKe1x/QjIwShk0B1FNS1J5xgFp4Sh4wFNCP719XbN/H6h8GEGI2GYBAA6bDAF18+M6sodwsZ7Z24QZJ6YDk6DgxKvRgKBeQgR51Q4UeDCUCMtOjawhAAFoP0KVH7+Wy1LNI7haSgFwNKR4CQACKBORnSPQKwoCcDOmeQBuQhyHp/eUBqRtSH98BkCgjj9nrypMPZg3uxmxtQ0BjSnId2RnQ7JgShk0B1MdT4JJZgCb852vxz56jBqBEK60DEGLw5AVIDo0fprq6+1EuGzfLyd2ioAOjCEAhdOQYFXRg5AwoXM/4hgo9GPIEBBoJQwAC0HqAtp59GjC4/LcBLzUoIAxJ6AEQgHwBYWh8PaMDwtDgegQAYWjw6wgAimUkcRcZQFGMhC5S1158lsuYjtwt6vjrp7rZuNE9gTYgaUwes/sAGt+T5c517MHdnLpZyZk0C9A0c4wAIAIQAYgARAQgAhABiABEAGICAhDN1l/rcaUbETpSiwAAAABJRU5ErkJggg=="
