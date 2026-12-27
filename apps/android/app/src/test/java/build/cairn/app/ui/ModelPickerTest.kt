package build.cairn.app.ui

import android.content.ActivityNotFoundException
import android.content.ContextWrapper
import android.content.Intent
import android.os.Bundle
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ModelPickerTest : ModelPickerCases() {
    override fun captureReasoning() = capture("reasoning")

    override fun captureDefaultModel() = capture("claude-default")

    @Test
    fun resumeSelectionUsesTheDisplayedDefaultModelId() {
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(model = "gpt-6-sol", isDefault = true),
                        CodingAgentModel(model = "gpt-6-luna"),
                    ),
            )
        val selected = selectedModel(catalog, "", "")

        assertEquals("gpt-6-sol", resumeSelectionModelId(selected, "", ""))
    }

    @Test
    fun resumeSelectionUsesModelDefaultAfterChangeAndKeepsSavedEffortWhenUnchanged() {
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "gpt-6-sol",
                            isDefault = true,
                            defaultReasoningEffort = "medium",
                        ),
                        CodingAgentModel(
                            model = "gpt-6-luna",
                            defaultReasoningEffort = "low",
                        ),
                    ),
            )
        val changedModel = selectedModel(catalog, "gpt-6-luna", "gpt-6-sol")
        val unchangedModel = selectedModel(catalog, "", "gpt-6-sol")

        assertEquals("low", pickerAppliedReasoning(changedModel, "", ""))
        assertEquals("high", pickerAppliedReasoning(unchangedModel, "", "high"))
    }

    @Test
    fun resumeSelectionKeepsUntouchedAndExplicitReasoningIntentsDistinct() {
        assertEquals(
            "",
            resumeSelectionReasoning(ResumeReasoningIntent.Untouched, "", "", false, "low"),
        )
        assertEquals(
            "high",
            resumeSelectionReasoning(ResumeReasoningIntent.Untouched, "", "high", false, "low"),
        )
        assertEquals(
            "low",
            resumeSelectionReasoning(ResumeReasoningIntent.Untouched, "", "high", true, "low"),
        )
        assertEquals(
            "low",
            resumeSelectionReasoning(ResumeReasoningIntent.ModelDefault, "", "high", false, "low"),
        )
        assertEquals(
            "xhigh",
            resumeSelectionReasoning(
                ResumeReasoningIntent.Effort("xhigh"),
                "",
                "high",
                true,
                "low",
            ),
        )
        assertEquals(
            "medium",
            resumeSelectionReasoning(
                ResumeReasoningIntent.Untouched,
                "medium",
                "high",
                true,
                "low",
            ),
        )
    }

    @Test
    fun resumeSelectionPreservesExplicitGroupedRouteIds() {
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "auto/sonnet",
                            isDefault = true,
                            routes =
                                listOf(
                                    ModelRoute(model = "opencode/sonnet"),
                                    ModelRoute(model = "opencode-go/sonnet"),
                                ),
                        )
                    ),
            )
        val selected = selectedModel(catalog, "opencode/sonnet", "auto/sonnet")

        assertEquals(
            "opencode/sonnet",
            resumeSelectionModelId(selected, "opencode/sonnet", "auto/sonnet"),
        )
        assertEquals(
            "opencode/sonnet",
            resumeSelectionModelId(selected, "", "opencode/sonnet"),
        )
        assertEquals("auto/sonnet", resumeSelectionModelId(selected, "", ""))
    }

    @Test
    fun resumeSelectionResolvesPinnedUnaliasedClaude1mDefaultModel() {
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "default",
                            displayName = "Opus 5.5 (1M context)",
                            resolvedModel = "claude-opus-5-5[1m]",
                            isDefault = true,
                            defaultReasoningEffort = "medium",
                        ),
                        CodingAgentModel(
                            model = "opus",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "high",
                        ),
                    ),
            )
        val selected = selectedModel(catalog, "", "claude-opus-5-5[1m]", "claude")

        assertEquals("default", selected?.model)
        assertEquals("medium", selected?.defaultReasoningEffort)
        assertEquals(
            "claude-opus-5-5[1m]",
            resumeSelectionModelId(selected, "", "claude-opus-5-5[1m]"),
        )
    }

    private fun explain(about: String) {
        compose
            .onNodeWithContentDescription(helpLabel(about))
            .performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }

    private fun capture(name: String, tag: String = "model-settings-sheet") {
        val file = java.io.File("build/reports/model-picker/$name.png")
        file.parentFile!!.mkdirs()
        compose.onNodeWithTag(tag).captureToImage().asAndroidBitmap().let { bitmap ->
            file.outputStream().use {
                bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
            }
        }
    }

    @Test
    fun unifiedSheetGroupsAgentModelAndReasoning() {
        val efforts =
            listOf("low", "medium", "high", "xhigh").map { ReasoningOption(reasoningEffort = it) }
        val codex =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "gpt-6-sol",
                            displayName = "GPT-6 Sol",
                            description = "Le plus capable pour le code complexe.",
                            isDefault = true,
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts = efforts,
                        ),
                        CodingAgentModel(
                            model = "gpt-6-luna",
                            displayName = "GPT-6 Luna",
                            description = "Rapide et économique pour les tâches courantes.",
                            defaultReasoningEffort = "low",
                            supportedReasoningEfforts = efforts,
                        ),
                    ),
            )
        val claude =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "default",
                            displayName = "Par défaut",
                            description = "Modèle recommandé pour votre abonnement.",
                            isDefault = true,
                            defaultReasoningEffort = "high",
                            supportedReasoningEfforts = efforts,
                        ),
                        CodingAgentModel(
                            model = "opus",
                            displayName = "Opus",
                            description = "Pour les travaux les plus exigeants.",
                            defaultReasoningEffort = "high",
                            supportedReasoningEfforts = efforts,
                        ),
                        CodingAgentModel(
                            model = "sonnet",
                            displayName = "Sonnet",
                            description = "Équilibre entre vitesse et qualité.",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts = efforts,
                        ),
                    ),
            )
        var theme by mutableStateOf("light")
        compose.setContent {
            var provider by remember { mutableStateOf("codex") }
            var model by remember { mutableStateOf("gpt-6-sol") }
            var reasoning by remember { mutableStateOf("high") }
            CairnTheme(theme) {
                Surface(Modifier.fillMaxSize()) {
                    Column(Modifier.padding(12.dp).testTag("picker-preview")) {
                        ModelPicker(
                            if (provider == "claude") claude else codex,
                            model,
                            reasoning,
                            "gpt-6-sol",
                            inherit = true,
                            provider = provider,
                            changeProvider = {
                                provider = it
                                model = ""
                                reasoning = ""
                            },
                            switching = provider == "claude",
                        ) { m, r ->
                            model = m
                            reasoning = r
                        }
                    }
                }
            }
        }
        capture("assistant-pill-light", "picker-preview")
        compose.onNodeWithTag("model-picker").performClick()
        capture("assistant-codex-light")
        compose.onNodeWithText("Claude Code").performClick()
        compose.onNodeWithText("Opus").performClick()
        capture("assistant-claude-light")
        theme = "dark"
        compose.waitForIdle()
        capture("assistant-claude-dark")
        compose.onNodeWithText("Codex").performClick()
        capture("assistant-codex-dark")
        compose.onNodeWithText("Terminé").performClick()
        capture("assistant-pill-dark", "picker-preview")
    }

    @Test
    fun oneModelOfferedByTwoConnectionsRunsAutoOrOnAPinnedOne() {
        val shared = listOf("medium", "high").map { ReasoningOption(reasoningEffort = it) }
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "auto/claude-sonnet-4-5",
                            routes =
                                listOf(
                                    ModelRoute(
                                        model = "opencode-go/claude-sonnet-4.5",
                                        provider = "opencode-go",
                                        providerName = "OpenCode Go",
                                        billing = "subscription",
                                        supportedReasoningEfforts = shared,
                                    ),
                                    ModelRoute(
                                        model = "opencode/claude-sonnet-4-5",
                                        provider = "opencode",
                                        providerName = "OpenCode Zen",
                                        billing = "credits",
                                        supportedReasoningEfforts =
                                            shared + ReasoningOption(reasoningEffort = "max"),
                                    ),
                                ),
                            displayName = "Claude Sonnet 4.5",
                            description = "Via OpenCode Go, then OpenCode Zen",
                            isDefault = true,
                            supportedReasoningEfforts = shared,
                        )
                    ),
            )
        var chosen = "auto/claude-sonnet-4-5" to "high"
        compose.setContent {
            var model by remember { mutableStateOf(chosen.first) }
            var reasoning by remember { mutableStateOf(chosen.second) }
            CairnTheme("light") {
                Surface(Modifier.fillMaxSize()) {
                    ModelPicker(catalog, model, reasoning, provider = "opencode") { m, r ->
                        model = m
                        reasoning = r
                        chosen = m to r
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithText("Dans l’ordre de vos connexions.").assertExists()
        capture("opencode-routes-auto")
        explain("Connexion")
        compose
            .onNodeWithText("Essaie OpenCode Go, puis OpenCode Zen", substring = true)
            .assertExists()
        explain("Connexion")
        compose.onNodeWithText("OpenCode Zen · Crédits").performClick()
        compose.waitForIdle()
        // Pinning keeps the model and a reasoning level both routes offer.
        assert(chosen == ("opencode/claude-sonnet-4-5" to "high")) { chosen.toString() }
        compose.onNodeWithText("Attend si la limite est atteinte.").assertExists()
        capture("opencode-routes-pinned")
        explain("Connexion")
        compose.onNodeWithText("Uniquement sur OpenCode Zen", substring = true).assertExists()
        compose.onNodeWithText("Auto").performClick()
        compose.waitForIdle()
        assert(chosen.first == "auto/claude-sonnet-4-5") { chosen.toString() }
    }

    @Test
    fun antigravityChoosesAModelWithReasoningAndNoSpeed() {
        val efforts =
            listOf("low", "medium", "high", "xhigh").map { ReasoningOption(reasoningEffort = it) }
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "gemini-4-neon",
                            displayName = "Gemini 4 Neon",
                            description = "Via Gemini API, Google Cloud",
                            isDefault = true,
                            defaultReasoningEffort = "high",
                            supportedReasoningEfforts = efforts,
                        ),
                        CodingAgentModel(
                            model = "gemini-4-flare",
                            displayName = "Gemini 4 Flare",
                            description = "Via Gemini API",
                            defaultReasoningEffort = "low",
                            supportedReasoningEfforts = efforts.take(2),
                        ),
                    ),
            )
        var chosen = "" to ""
        compose.setContent {
            var model by remember { mutableStateOf("") }
            var reasoning by remember { mutableStateOf("") }
            CairnTheme("light") {
                Surface(Modifier.fillMaxSize()) {
                    ModelPicker(
                        catalog,
                        model,
                        reasoning,
                        provider = "antigravity",
                        changeSpeed = {},
                    ) { m, r ->
                        model = m
                        reasoning = r
                        chosen = m to r
                    }
                }
            }
        }
        // Like the web, an Antigravity agent may keep no model: the account kind's default runs.
        compose.waitForIdle()
        assert(chosen == ("" to "")) { chosen.toString() }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithText("Via Gemini API, Google Cloud").assertExists()
        compose.onNodeWithText("Défaut du fournisseur").assertExists()
        explain("Modèles de vos connexions")
        compose
            .onNodeWithText("clé API Gemini, Google Cloud ou compte Google", substring = true)
            .assertExists()
        compose.onNodeWithTag("speed-options").assertDoesNotExist()
        capture("antigravity-models")
        compose.onNodeWithText("Gemini 4 Flare").performClick()
        compose.waitForIdle()
        assert(chosen == ("gemini-4-flare" to "")) { chosen.toString() }
    }

    @Test
    fun usageLinkOffersCopyWhenNoBrowserCanOpenIt() {
        var available = false
        var opened: String? = null
        compose.setContent {
            val context = LocalContext.current
            val browser =
                remember(context) {
                    object : ContextWrapper(context) {
                        override fun startActivity(intent: Intent, options: Bundle?) {
                            if (!available) throw ActivityNotFoundException()
                            opened = intent.dataString
                        }
                    }
                }
            CairnTheme {
                CompositionLocalProvider(LocalContext provides browser) {
                    Column { SpeedUsageLink() }
                }
            }
        }
        val link = compose.onNodeWithText("Consommation selon votre offre")
        compose.onNodeWithText("Copier le lien").assertDoesNotExist()
        link.performClick()
        compose.onNodeWithText("Impossible d’ouvrir le navigateur.").assertExists()
        compose.onNodeWithText("Copier le lien").assertIsEnabled()

        compose.runOnIdle { available = true }
        link.performClick()
        compose.onNodeWithText("Copier le lien").assertDoesNotExist()
        compose.runOnIdle { assertEquals(SPEED_USAGE_URL, opened) }
    }

    @Test
    fun speedIsKeptAcrossModelsAndOnlyClaimedWhereCodexOffersIt() {
        val fast =
            ServiceTier(id = "priority", name = "Fast", description = "2x speed, increased usage")
        val ultrafast =
            ServiceTier(
                id = "ultrafast",
                name = "Ultrafast",
                description = "Fastest speed, highest usage",
                limited = true,
            )
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "gpt-6-astra",
                            displayName = "GPT-6 Astra",
                            isDefault = true,
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                            serviceTiers = listOf(fast, ultrafast),
                        ),
                        CodingAgentModel(
                            model = "gpt-6-luna",
                            displayName = "GPT-6 Luna",
                            defaultReasoningEffort = "low",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "low")),
                            serviceTiers = emptyList(),
                        ),
                    ),
            )
        var chosen = Triple("", "", "")
        compose.setContent {
            var model by remember { mutableStateOf("") }
            var reasoning by remember { mutableStateOf("") }
            var speed by remember { mutableStateOf("") }
            CairnTheme("light") {
                Surface(Modifier.fillMaxSize()) {
                    ModelPicker(
                        catalog,
                        model,
                        reasoning,
                        "gpt-6-astra",
                        inherit = true,
                        speed = speed,
                        defaultSpeed = "priority",
                        changeSpeed = {
                            speed = it
                            chosen = Triple(model, reasoning, it)
                        },
                    ) { m, r ->
                        model = m
                        reasoning = r
                        chosen = Triple(m, r, speed)
                    }
                }
            }
        }
        // The agent's Fast speed is inherited and named with Codex's words, with no duplicate chip.
        compose.onNodeWithContentDescription("vitesse Fast", substring = true).assertExists()
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithTag("speed-default").assertIsSelected()
        compose
            .onAllNodes(hasText("Fast") and hasAnyAncestor(hasTestTag("speed-options")))
            .assertCountEquals(1)
        compose.onNodeWithText("· défaut agent").assertExists()
        compose.onNodeWithText("Ultrafast").performClick()
        compose.waitForIdle()
        assert(chosen.third == "ultrafast") { chosen.toString() }
        capture("speed-ultrafast")
        explain("Vitesse")
        compose.onNodeWithText("Tous vos comptes Codex", substring = true).assertExists()
        explain("Vitesse")

        // A model change resets the reasoning level, not the speed, and never claims a speed
        // the new model lacks.
        compose.onNodeWithText("GPT-6 Luna").performClick()
        compose.waitForIdle()
        assert(chosen == Triple("gpt-6-luna", "", "ultrafast")) { chosen.toString() }
        compose.onNodeWithText("Vitesse Ultrafast non listée, sans doute Standard.").assertExists()
        capture("speed-unavailable")
        explain("Vitesse")
        compose.onNodeWithText("ne liste pas la vitesse Ultrafast", substring = true).assertExists()
        compose
            .onNode(hasText("Standard") and hasAnyAncestor(hasTestTag("speed-options")))
            .performClick()
        compose.waitForIdle()
        assert(chosen.third == STANDARD_SPEED) { chosen.toString() }
        compose.onNodeWithText("Terminé").performClick()
        compose
            .onNodeWithContentDescription("vitesse Ultrafast", substring = true)
            .assertDoesNotExist()
    }
}
