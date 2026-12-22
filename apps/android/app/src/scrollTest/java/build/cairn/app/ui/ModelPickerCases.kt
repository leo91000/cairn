package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Density
import build.cairn.app.data.*
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

abstract class ModelPickerCases {
    @get:Rule val compose = createComposeRule()
    private val catalog =
        ModelCatalog(
            connected = true,
            models =
                listOf(
                    CodingAgentModel(
                        model = "large",
                        displayName = "Grand modèle",
                        isDefault = true,
                        defaultReasoningEffort = "medium",
                        supportedReasoningEfforts =
                            listOf("low", "medium", "high", "max", "ultra").map {
                                ReasoningOption(reasoningEffort = it)
                            },
                    ),
                    CodingAgentModel(
                        model = "fast",
                        displayName = "Modèle rapide",
                        defaultReasoningEffort = "low",
                        supportedReasoningEfforts =
                            listOf(
                                ReasoningOption(reasoningEffort = "low"),
                                ReasoningOption(reasoningEffort = "high"),
                            ),
                    ),
                    CodingAgentModel(
                        model = "hidden",
                        displayName = "Modèle masqué",
                        hidden = true,
                    ),
                ) +
                    (1..5).map {
                        CodingAgentModel(model = "extra-$it", displayName = "Modèle annexe $it")
                    },
        )

    protected open fun captureReasoning() = Unit

    protected open fun selectMaximumEffort() {
        compose.onNodeWithTag("reasoning-slider").performTouchInput {
            swipe(center, androidx.compose.ui.geometry.Offset(width - 24f, centerY))
        }
    }

    @Test
    fun reasoningSliderRespondsToTouch() {
        var result = "high"
        compose.setContent {
            var effort by remember { mutableStateOf("high") }
            CairnTheme("dark") {
                SurfaceForTest {
                    ReasoningControl(catalog.models.first(), effort, "high", true) {
                        effort = it
                        result = it
                    }
                }
            }
        }
        compose.onNodeWithTag("reasoning-slider").performTouchInput {
            swipe(center, androidx.compose.ui.geometry.Offset(width - 24f, centerY))
        }
        compose.runOnIdle { assertEquals("ultra", result) }
    }

    @Test
    fun searchSwitchesToAMatchingConnectedAgentAndKeepsSettingsVisible() {
        var provider by mutableStateOf("codex")
        var model by mutableStateOf("")
        val claudeModel =
            CodingAgentModel(
                defaultReasoningEffort = "medium",
                supportedReasoningEfforts =
                    listOf("low", "medium", "high", "xhigh", "max").map {
                        ReasoningOption(reasoningEffort = it)
                    },
            )
        val claude =
            ModelCatalog(
                connected = true,
                error = "Un compte est indisponible.",
                models =
                    listOf(
                        claudeModel.copy(
                            model = "default",
                            displayName = "Opus",
                            resolvedModel = "claude-opus-5-6[1m]",
                            isDefault = true,
                        ),
                        claudeModel.copy(
                            model = "opus[1m]",
                            displayName = "Opus",
                            resolvedModel = "claude-opus-5-6[1m]",
                        ),
                        claudeModel.copy(
                            model = "sonnet",
                            displayName = "Sonnet",
                            resolvedModel = "claude-sonnet-5-6",
                        ),
                        claudeModel.copy(
                            model = "sonnet-old",
                            resolvedModel = "claude-sonnet-5-6",
                            displayName = "Sonnet masqué",
                            hidden = true,
                        ),
                    ),
            )
        var catalogs by
            mutableStateOf(mapOf("codex" to catalog.copy(connected = true), "claude" to claude))
        compose.setContent {
            CairnTheme {
                ModelPicker(
                    catalogs.getValue(provider),
                    model,
                    "",
                    provider = provider,
                    catalogs = catalogs,
                    changeProvider = { provider = it },
                    refreshCatalog = { catalogs[it] },
                    searchCatalog = { catalogs[it] },
                ) { m, _ ->
                    model = m
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithText("Rechercher un modèle").performTextInput("claude sonnet-5-6")
        compose.onNodeWithTag("reasoning-slider").assertExists()
        compose.onNodeWithText("Certains résultats peuvent manquer.").assertExists()
        compose.onNodeWithText("Sonnet masqué").assertDoesNotExist()
        compose.onNodeWithText("Sonnet").performScrollTo().performClick()
        compose.onNode(hasText("Sonnet") and isSelectable()).assertIsSelected()
        compose
            .onNodeWithTag("reasoning-slider")
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Moyen"))
        compose.runOnIdle {
            assertEquals("claude", provider)
            assertEquals("sonnet", model)
        }
        compose.onNodeWithContentDescription("Rechercher un modèle").performClick()
        compose.onNodeWithText("Rechercher un modèle").performTextInput("opus[1m] opus-5-6")
        compose.onAllNodes(hasText("Opus") and isSelectable()).assertCountEquals(1)
        compose.runOnIdle {
            catalogs = catalogs + ("claude" to claude.copy(models = claude.models.take(1)))
        }
        compose.onNodeWithText("Codex").performScrollTo().performClick()
        compose.onNodeWithText("Rechercher un modèle").performTextInput("claude sonnet")
        compose.onNodeWithText("Aucun modèle trouvé.").assertExists()
        compose.onNode(hasText("Sonnet") and isSelectable()).assertDoesNotExist()
    }

    @Test
    fun disconnectedAgentCanSearchOtherAgentsAfterTheirInventoryRefreshes() {
        var provider by mutableStateOf("codex")
        var model by mutableStateOf("saved")
        val availability = CompletableDeferred<ModelCatalog>()
        var fresh = CompletableDeferred<ModelCatalog>()
        val claude =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(model = "opus", displayName = "Opus", isDefault = true)
                    ),
            )
        val catalogs = mapOf("codex" to ModelCatalog(connected = false), "claude" to claude)
        compose.setContent {
            CairnTheme {
                ModelPicker(
                    catalogs.getValue(provider),
                    model,
                    "",
                    provider = provider,
                    catalogs = catalogs,
                    changeProvider = {
                        provider = it
                        model = ""
                    },
                    savedProvider = "claude",
                    refreshCatalog = {
                        if (it == "claude") availability.await()
                        else catalogs[it] ?: ModelCatalog(connected = false)
                    },
                    searchCatalog = { fresh.await() },
                ) { m, _ ->
                    model = m
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithContentDescription("Rechercher un modèle").performClick()
        compose.onNodeWithText("Rechercher un modèle").performTextInput("Opus")
        compose.onNodeWithText("Recherche en cours…").assertExists()
        val result = hasText("Opus") and isSelectable()
        compose.onNode(result).assertDoesNotExist()
        compose.runOnIdle { assertEquals("saved", model) }
        compose.onNodeWithText("Aucun modèle trouvé.").assertDoesNotExist()
        availability.complete(claude)
        compose.waitUntil(10000) {
            compose
                .onAllNodes(hasTestTag("refresh-models") and isEnabled())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(result).assertDoesNotExist()
        fresh.complete(claude.copy(stale = true))
        compose.waitUntil(10000) { compose.onAllNodes(result).fetchSemanticsNodes().isNotEmpty() }
        // A new availability cycle must also refresh inventories for the active query.
        compose.runOnIdle { fresh = CompletableDeferred() }
        compose.onNodeWithTag("refresh-models").performScrollTo().performClick()
        compose.onNodeWithText("Recherche en cours…").assertExists()
        compose.onNode(result).assertDoesNotExist()
        fresh.complete(claude)
        compose.waitUntil(10000) { compose.onAllNodes(result).fetchSemanticsNodes().isNotEmpty() }
        // With the keyboard open on short screens, the whole list may be below the sheet viewport.
        // Scroll the outer sheet first, then the result within the list.
        compose.onNodeWithTag("model-list").performScrollTo()
        compose.onNode(result).performScrollTo().assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals("claude", provider) }
    }

    @Test
    fun selectionSurvivesRecreationAndModelChangeResetsEffort() {
        val restoration = StateRestorationTester(compose)
        var result = "" to ""
        restoration.setContent {
            var model by rememberSaveable { mutableStateOf("") }
            var reasoning by rememberSaveable { mutableStateOf("") }
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(catalog, model, reasoning, "large", "high", inherit = true) { m, r
                        ->
                        model = m
                        reasoning = r
                        result = m to r
                    }
                }
            }
        }
        compose
            .onNodeWithTag("model-picker")
            .assertTextContains("Grand modèle")
            .assertTextContains("Élevé")
            .performClick()
        selectMaximumEffort()
        compose.runOnIdle { assertEquals("ultra", result.second) }
        captureReasoning()
        compose.onNodeWithText("Terminé").performClick()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("model-picker").assertTextContains("Ultra").performClick()
        // Sliding back to the inherited default ("high", index 2) clears the override.
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(2f)
        }
        compose.runOnIdle { assertEquals("", result.second) }
        compose
            .onNodeWithTag("reasoning-slider")
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Élevé"))
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(3f)
        }
        compose.runOnIdle { assertEquals("max", result.second) }
        compose.onNodeWithText("Modèle masqué").assertDoesNotExist()
        compose.onNodeWithText("Rechercher un modèle").performTextInput("rapide")
        compose.onNodeWithText("Modèle annexe 1").assertDoesNotExist()
        compose.onNodeWithText("Modèle rapide").performScrollTo().assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals("fast" to "", result) }
        // The effort control follows the chosen model inside the same sheet.
        compose
            .onNodeWithTag("reasoning-slider")
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Faible"))
            .performSemanticsAction(SemanticsActions.SetProgress) { it(1f) }
        compose.runOnIdle { assertEquals("fast" to "high", result) }
        compose.onNodeWithText("Terminé").performClick()
        compose
            .onNodeWithTag("model-picker")
            .assertTextContains("Modèle rapide")
            .assertTextContains("Élevé")
    }

    @Test
    fun inheritedBlankModelStaysBlankWhileNonInheritingPickerSelectsCatalogDefault() {
        val openCodeCatalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "auto/sonnet",
                            displayName = "Sonnet",
                            isDefault = true,
                            routes =
                                listOf(
                                    ModelRoute(
                                        model = "opencode/sonnet",
                                        provider = "opencode",
                                        providerName = "OpenCode Zen",
                                        billing = "credits",
                                    ),
                                    ModelRoute(
                                        model = "opencode-go/sonnet",
                                        provider = "opencode-go",
                                        providerName = "OpenCode Go",
                                        billing = "subscription",
                                    ),
                                ),
                        )
                    ),
            )
        var inheritedModel by mutableStateOf("")
        var explicitModel by mutableStateOf("")
        compose.setContent {
            androidx.compose.foundation.layout.Column {
                ModelPicker(
                    openCodeCatalog,
                    inheritedModel,
                    "",
                    inherit = true,
                    provider = "opencode",
                ) { model, _ ->
                    inheritedModel = model
                }
                ModelPicker(
                    openCodeCatalog,
                    explicitModel,
                    "",
                    inherit = false,
                    provider = "opencode",
                ) { model, _ ->
                    explicitModel = model
                }
            }
        }

        compose.waitForIdle()

        assertEquals("", inheritedModel)
        assertEquals("auto/sonnet", explicitModel)
    }

    @Test
    fun newAgentReasoningFollowsNativeDefaultsWithoutPinningAnEffort() {
        val agent = newAgent().copy(model = "large")
        var defaults by
            mutableStateOf(build.cairn.contracts.CodingAgentPreferences("large", "low", ""))
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        catalog.copy(nativeDefaults = defaults),
                        agent.model,
                        agent.reasoning,
                        field = true,
                    ) { _, _ ->
                        fail("Loading native defaults must not personalize a new agent")
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").assertTextContains("Raisonnement faible")
        compose.runOnIdle { defaults = defaults.copy(reasoning = "medium") }
        compose.onNodeWithTag("model-picker").assertTextContains("Raisonnement moyen")
        assertEquals("", agent.reasoning)
    }

    @Test
    fun codexKeepsBlankModelWhenPickerDoesNotInherit() {
        var model by mutableStateOf("")
        compose.setContent {
            ModelPicker(catalog, model, "", inherit = false, provider = "codex") { selected, _ ->
                model = selected
            }
        }

        compose.waitForIdle()

        assertEquals("", model)
    }

    @Test
    fun inheritedDisplayedDefaultAndExplicitDefaultUseDifferentReasoningIntents() {
        var model by mutableStateOf("")
        var reasoning by mutableStateOf("")
        var intent by mutableStateOf<ResumeReasoningIntent>(ResumeReasoningIntent.Untouched)
        compose.setContent {
            ModelPicker(
                catalog,
                model,
                reasoning,
                defaultModel = "large",
                defaultReasoning = "high",
                inherit = true,
                onReasoningIntent = { intent = it },
            ) { selectedModel, selectedReasoning ->
                model = selectedModel
                reasoning = selectedReasoning
            }
        }

        compose.onNodeWithTag("model-picker").assertTextContains("Grand modèle").performClick()
        // The default model appears once (no duplicate "Modèle de l'agent" card).
        compose.onAllNodes(hasText("Grand modèle") and isSelectable()).assertCountEquals(1)
        // Picking a non-default effort ("low", index 0) sets an explicit Effort intent.
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(0f)
        }
        compose.runOnIdle {
            assertEquals("", model)
            assertEquals("low", reasoning)
            assertEquals(ResumeReasoningIntent.Effort("low"), intent)
        }
        // Sliding back to the inherited default ("high", index 2) restores Untouched.
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(2f)
        }
        compose.runOnIdle {
            assertEquals("", model)
            assertEquals("", reasoning)
            assertEquals(ResumeReasoningIntent.Untouched, intent)
        }

        // Switching to another model and returning to its default effort sets ModelDefault.
        compose.onNodeWithText("Rechercher un modèle").performTextInput("rapide")
        compose.onNode(hasText("Modèle rapide") and isSelectable()).performScrollTo().performClick()
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(1f)
        }
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(0f)
        }
        compose.runOnIdle {
            assertEquals("fast", model)
            assertEquals("", reasoning)
            assertEquals(ResumeReasoningIntent.ModelDefault, intent)
        }
    }

    @Test
    fun agentSettingsOffersDiscreetFollowDefaultToggleOnByDefault() {
        var model by mutableStateOf("")
        var reasoning by mutableStateOf("")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        catalog,
                        model,
                        reasoning,
                        field = true,
                    ) { m, r ->
                        model = m
                        reasoning = r
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onAllNodes(hasText("Grand modèle") and isSelectable()).assertCountEquals(1)
        compose.onNodeWithTag("follow-default-toggle").assertIsOn().performClick()
        compose.runOnIdle { assertEquals("large", model) }
        compose.onNodeWithTag("follow-default-toggle").assertIsOff().performClick()
        compose.runOnIdle { assertEquals("", model) }
        // Switching away and returning to the default model re-enables the toggle by default.
        compose.onNode(hasSetTextAction()).performTextInput("rapide")
        compose.onNode(hasText("Modèle rapide") and isSelectable()).performScrollTo().performClick()
        compose.runOnIdle { assertEquals("fast", model) }
        compose.onNode(hasSetTextAction()).performTextClearance()
        compose.onNode(hasText("Grand modèle") and isSelectable()).performScrollTo().performClick()
        compose.runOnIdle { assertEquals("", model) }
        compose.onNodeWithTag("follow-default-toggle").assertIsOn()
    }

    @Test
    fun agentSettingsLabelsFollowInstallationDefaultsOnlyWhenThatFieldIsInherited() {
        var model by mutableStateOf("")
        var reasoning by mutableStateOf("")
        var nativeDefaults by
            mutableStateOf(build.cairn.contracts.CodingAgentPreferences("", "low", ""))
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        catalog.copy(nativeDefaults = nativeDefaults),
                        model,
                        reasoning,
                        defaultModel = "",
                        defaultReasoning = "",
                        inherit = false,
                        field = true,
                    ) { m, r ->
                        model = m
                        reasoning = r
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        // Only reasoning is inherited from installation defaults; model still follows Codex
        // default.
        compose.onNodeWithText("Recommandé").assertExists()
        compose.onNodeWithText("Défaut installation").assertDoesNotExist()
        compose.onNodeWithText("Suivre le défaut de Codex").assertExists()
        compose.onNodeWithText("· défaut installation").assertExists()
        compose.runOnIdle { nativeDefaults = nativeDefaults.copy(model = "large") }
        compose.onNodeWithText("Défaut installation").assertExists()
        compose.onNodeWithText("Suivre le défaut de l’installation").assertExists()
    }

    @Test
    fun unsupportedSavedEffortOnModelWithoutEffortsRemainsRecoverable() {
        var effort by mutableStateOf("high")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(catalog, "extra-1", effort) { _, r -> effort = r }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose
            .onNodeWithText(
                "Ce niveau n’est pas proposé par le modèle. Choisissez un niveau disponible ou le réglage par défaut."
            )
            .assertExists()
        compose.onNodeWithTag("reasoning-default").performScrollTo().performClick()
        compose.runOnIdle { assertEquals("", effort) }
    }

    @Test
    fun distinctNonDefaultClaudeAliasesSharingResolvedModelStaySeparate() {
        val claudeCatalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "default",
                            displayName = "Opus 5.5 (1M)",
                            resolvedModel = "claude-opus-5-5[1m]",
                            isDefault = true,
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                        CodingAgentModel(
                            model = "opus",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                        CodingAgentModel(
                            model = "opusplan",
                            displayName = "Opus Plan",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                    ),
            )
        var model by mutableStateOf("")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        claudeCatalog,
                        model,
                        "",
                        defaultModel = "opus",
                        inherit = true,
                        provider = "claude",
                    ) { m, _ ->
                        model = m
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNode(hasText("Opus 5.5") and isSelectable()).assertIsSelected()
        compose.onNode(hasText("Opus Plan") and isSelectable()).assertExists().performClick()
        compose.runOnIdle { assertEquals("opusplan", model) }
        compose.onNode(hasText("Opus Plan") and isSelectable()).assertIsSelected()
    }

    @Test
    fun claudeUnaliased1mDefaultCanBePinnedAndUnpinnedInAgentSettings() {
        val claude1m =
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
                            supportedReasoningEfforts =
                                listOf("low", "medium", "high").map {
                                    ReasoningOption(reasoningEffort = it)
                                },
                        ),
                        CodingAgentModel(
                            model = "opus",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf("low", "medium", "high").map {
                                    ReasoningOption(reasoningEffort = it)
                                },
                        ),
                    ),
            )
        var model by mutableStateOf("")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        claude1m,
                        model,
                        "",
                        provider = "claude",
                        field = true,
                    ) { m, _ ->
                        model = m
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithTag("follow-default-toggle").assertIsOn().performClick()
        compose.runOnIdle { assertEquals("claude-opus-5-5[1m]", model) }
        compose.onNodeWithText("Modèle enregistré · absent du catalogue").assertDoesNotExist()
        compose.onNodeWithTag("follow-default-toggle").assertIsOff().performClick()
        compose.runOnIdle { assertEquals("", model) }
    }

    @Test
    fun claudePinned1mDefaultResolvesInInheritedChatsAndUnderOtherInstallationDefault() {
        val claude1m =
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
                            supportedReasoningEfforts =
                                listOf("low", "medium", "high").map {
                                    ReasoningOption(reasoningEffort = it)
                                },
                        ),
                        CodingAgentModel(
                            model = "sonnet",
                            displayName = "Sonnet 5.5",
                            resolvedModel = "claude-sonnet-5-5",
                            defaultReasoningEffort = "high",
                            supportedReasoningEfforts =
                                listOf("low", "high").map { ReasoningOption(reasoningEffort = it) },
                        ),
                    ),
            )
        var model by mutableStateOf("")
        var defaultModel by mutableStateOf("claude-opus-5-5[1m]")
        var field by mutableStateOf(false)
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        claude1m,
                        model,
                        "",
                        defaultModel = defaultModel,
                        inherit = true,
                        provider = "claude",
                        field = field,
                    ) { m, _ ->
                        model = m
                    }
                }
            }
        }
        // Chat inheriting an agent that pinned Claude's unaliased [1m] default keeps one card and
        // its reasoning options.
        compose
            .onNodeWithTag("model-picker")
            .assertTextContains("Opus 5.5 (1M context)")
            .performClick()
        compose.onNode(hasText("Opus 5.5 (1M context)") and isSelectable()).assertIsSelected()
        compose.onNodeWithText("Défaut agent").assertExists()
        compose.onNodeWithTag("reasoning-slider").assertExists()
        compose.onNodeWithText("Modèle enregistré · absent du catalogue").assertDoesNotExist()
        compose.onNodeWithText("Terminé").performClick()

        // Agent settings with a different installation default ("sonnet") still resolves a pinned
        // "claude-opus-5-5[1m]" to the default catalog row instead of treating it as missing.
        compose.runOnIdle {
            field = true
            defaultModel = "sonnet"
            model = "claude-opus-5-5[1m]"
        }
        compose
            .onNodeWithTag("model-picker")
            .assertTextContains("Opus 5.5 (1M context)")
            .performClick()
        compose.onNode(hasText("Opus 5.5 (1M context)") and isSelectable()).assertIsSelected()
        compose.onNodeWithTag("reasoning-slider").assertExists()
        compose.onNodeWithText("Modèle enregistré · absent du catalogue").assertDoesNotExist()
    }

    @Test
    fun claudeDefaultDoesNotMergeHybridOpusplanOrStampRecommendedOnIt() {
        val hybridCatalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "default",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            isDefault = true,
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                        CodingAgentModel(
                            model = "opusplan",
                            displayName = "Opus Plan",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                        CodingAgentModel(
                            model = "opus",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                        CodingAgentModel(
                            model = "sonnet",
                            displayName = "Sonnet 5.5",
                            resolvedModel = "claude-sonnet-5-5",
                            defaultReasoningEffort = "medium",
                            supportedReasoningEfforts =
                                listOf(ReasoningOption(reasoningEffort = "medium")),
                        ),
                    ),
            )
        var model by mutableStateOf("")
        var defaultModel by mutableStateOf("")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        hybridCatalog,
                        model,
                        "",
                        defaultModel = defaultModel,
                        inherit = defaultModel.isNotBlank(),
                        provider = "claude",
                        field = true,
                    ) { m, _ ->
                        model = m
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        // `default` merges with `opus`, keeps `opusplan` visible, and pins `opus` (never opusplan).
        compose.onNode(hasText("Opus Plan") and isSelectable()).assertExists()
        compose.onAllNodes(hasText("Opus 5.5") and isSelectable()).assertCountEquals(1)
        compose.onNodeWithTag("follow-default-toggle").assertIsOn().performClick()
        compose.runOnIdle { assertEquals("opus", model) }
        compose.onNodeWithText("Terminé").performClick()

        // When another model is the installation default, `Recommended` moves only to `opus`.
        compose.runOnIdle {
            model = ""
            defaultModel = "sonnet"
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNode(hasText("Opus Plan") and isSelectable()).assertExists()
        compose.onAllNodesWithText("Recommandé").assertCountEquals(1)
        compose
            .onNode(hasText("Opus 5.5") and hasText("Recommandé") and isSelectable())
            .assertExists()
        compose
            .onNode(hasText("Opus Plan") and hasText("Recommandé") and isSelectable())
            .assertDoesNotExist()
    }

    @Test
    fun inheritedNonStandardSpeedStaysRecoverableAfterChoosingStandardOnModelWithoutTier() {
        val speedCatalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "fast-model",
                            displayName = "Fast Model",
                            isDefault = true,
                            serviceTiers = listOf(ServiceTier(id = "priority", name = "Fast")),
                        ),
                        CodingAgentModel(
                            model = "deep-model",
                            displayName = "Deep Model",
                            serviceTiers = emptyList(),
                        ),
                    ),
            )
        var speed by mutableStateOf("")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        speedCatalog,
                        "deep-model",
                        "",
                        defaultModel = "fast-model",
                        inherit = true,
                        speed = speed,
                        defaultSpeed = "priority",
                        changeSpeed = { speed = it },
                    ) { _, _ ->
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithTag("speed-default").assertIsSelected()
        compose
            .onNode(hasText("Standard") and hasAnyAncestor(hasTestTag("speed-options")))
            .performClick()
        compose.runOnIdle { assertEquals(STANDARD_SPEED, speed) }
        compose.onNodeWithTag("speed-default").performClick()
        compose.runOnIdle { assertEquals("", speed) }
    }

    @Test
    fun unknownDefaultReasoningStartsSliderAtDefaultStopInsteadOfLowestEffort() {
        val unknownDefaultCatalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "default",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            isDefault = true,
                            defaultReasoningEffort = "",
                            supportedReasoningEfforts =
                                listOf("low", "medium", "high", "max").map {
                                    ReasoningOption(reasoningEffort = it)
                                },
                        ),
                        CodingAgentModel(
                            model = "opus",
                            displayName = "Opus 5.5",
                            resolvedModel = "claude-opus-5-5",
                            defaultReasoningEffort = "",
                            supportedReasoningEfforts =
                                listOf("low", "medium", "high", "max").map {
                                    ReasoningOption(reasoningEffort = it)
                                },
                        ),
                    ),
            )
        var reasoning by mutableStateOf("")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(unknownDefaultCatalog, "", reasoning, provider = "claude") { _, r ->
                        reasoning = r
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        // Claude's "default" and "opus" sharing resolvedModel merge into a single card.
        compose.onAllNodes(hasText("Opus 5.5") and isSelectable()).assertCountEquals(1)
        compose
            .onNodeWithTag("reasoning-slider")
            .assert(
                SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Par défaut")
            )
        // Stop 1 is "low" ("Faible"), stop 0 returns to "" ("Par défaut").
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(1f)
        }
        compose.runOnIdle { assertEquals("low", reasoning) }
        compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
            SemanticsActions.SetProgress
        ) {
            it(0f)
        }
        compose.runOnIdle { assertEquals("", reasoning) }
    }

    @Test
    fun claudeDefaultAliasIsMergedIntoTheDefaultRow() {
        val claude =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "default",
                            displayName = "Default (recommended)",
                            description = "Opus avec 1M de contexte",
                            isDefault = true,
                        ),
                        CodingAgentModel(model = "sonnet", displayName = "Sonnet"),
                    ),
            )
        compose.setContent {
            CairnTheme("light") {
                SurfaceForTest { ModelPicker(claude, "", "", provider = "claude") { _, _ -> } }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onAllNodes(hasText("Default (recommended)") and isSelectable()).assertCountEquals(0)
        compose
            .onNode(hasText("Modèle par défaut") and isSelectable())
            .assertIsSelected()
            .assert(hasText("Opus avec 1M de contexte"))
        compose.onNodeWithText("Sonnet").assertExists()
    }

    protected open fun captureDefaultModel() = Unit

    @Test
    fun claudeDefaultNamesRemainUnpinnedWhenMetadataChanges() {
        var name by mutableStateOf("Opus Fixture (1M context)")
        var description by mutableStateOf("Model recommended for your subscription")
        var model by mutableStateOf("sonnet")
        var reasoning by mutableStateOf("high")
        compose.setContent {
            CairnTheme("dark") {
                SurfaceForTest {
                    ModelPicker(
                        ModelCatalog(
                            connected = true,
                            models =
                                listOf(
                                    CodingAgentModel(
                                        model = "default",
                                        displayName = name,
                                        description = description,
                                        isDefault = true,
                                    ),
                                    CodingAgentModel(model = "sonnet", displayName = "Sonnet"),
                                ),
                        ),
                        model,
                        reasoning,
                        provider = "claude",
                    ) { m, r ->
                        model = m
                        reasoning = r
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        val scenarios =
            listOf(
                Triple(
                    "Opus Fixture (1M context)",
                    "Model recommended for your subscription",
                    "Opus Fixture (1M context)",
                ),
                Triple(
                    "Opus description",
                    "Opus description · Details",
                    "Opus description",
                ),
                Triple(
                    "claude-opus-fixture[1m]",
                    "",
                    "claude-opus-fixture[1m]",
                ),
                Triple("Default (recommended)", "", "Modèle par défaut"),
            )
        for ((display, details, title) in scenarios) {
            compose.runOnIdle {
                name = display
                description = details
            }
            val default = compose.onNode(hasText(title) and isSelectable())
            default.performClick().assertIsSelected()
            compose.runOnIdle {
                assertEquals("", model)
                assertEquals("", reasoning)
            }
            if (display == "Opus Fixture (1M context)") captureDefaultModel()
            compose.onNodeWithText("Terminé").performClick()
            compose.onNodeWithTag("model-picker").assertTextContains(display).performClick()
            compose.onNode(hasText("Sonnet") and isSelectable()).performClick()
            compose.runOnIdle { assertEquals("sonnet", model) }
        }
    }

    @Test
    fun unknownModelDoesNotBorrowDefaultModelsEfforts() {
        compose.setContent {
            CairnTheme("light") {
                SurfaceForTest { ModelPicker(catalog, "missing", "max") { _, _ -> } }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithTag("reasoning-slider").assertDoesNotExist()
        compose
            .onNodeWithText(
                "Catalogue indisponible pour ce modèle. Le réglage enregistré est conservé."
            )
            .assertExists()
    }

    @Test
    fun enlargedTextAndUnsupportedSavedEffortRemainRecoverable() {
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(LocalDensity provides Density(density.density, 1.6f)) {
                var effort by remember { mutableStateOf("ultra") }
                CairnTheme("dark") {
                    SurfaceForTest { ModelPicker(catalog, "fast", effort) { _, r -> effort = r } }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose
            .onNodeWithText(
                "Ce niveau n’est pas proposé par le modèle. Choisissez un niveau disponible ou le réglage par défaut."
            )
            .assertExists()
        compose.onNodeWithTag("reasoning-default").performScrollTo().performClick()
        compose
            .onNodeWithTag("reasoning-slider")
            .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Faible"))
    }

    @Composable
    private fun SurfaceForTest(content: @Composable () -> Unit) {
        androidx.compose.material3.Surface(Modifier.fillMaxSize()) { Column { content() } }
    }

    @Test
    fun inheritedPinnedModelDropsRouteOnlyReasoningWhenReturningToAuto() {
        val shared = listOf("medium", "high").map { ReasoningOption(reasoningEffort = it) }
        val catalog =
            ModelCatalog(
                connected = true,
                models =
                    listOf(
                        CodingAgentModel(
                            model = "auto/sonnet",
                            displayName = "Sonnet",
                            supportedReasoningEfforts = shared,
                            routes =
                                listOf(
                                    ModelRoute(
                                        model = "opencode-go/sonnet",
                                        provider = "opencode-go",
                                        providerName = "OpenCode Go",
                                        billing = "subscription",
                                        supportedReasoningEfforts = shared,
                                    ),
                                    ModelRoute(
                                        model = "opencode/sonnet",
                                        provider = "opencode",
                                        providerName = "OpenCode Zen",
                                        billing = "credits",
                                        supportedReasoningEfforts =
                                            shared + ReasoningOption(reasoningEffort = "max"),
                                    ),
                                ),
                        )
                    ),
            )
        var chosen: Pair<String, String>? = null
        compose.setContent {
            var model by remember { mutableStateOf("") }
            var reasoning by remember { mutableStateOf("") }
            CairnTheme {
                SurfaceForTest {
                    ModelPicker(
                        catalog,
                        model,
                        reasoning,
                        defaultModel = "opencode/sonnet",
                        defaultReasoning = "max",
                        inherit = true,
                        conversationDefault = true,
                        provider = "opencode",
                    ) { m, r ->
                        model = m
                        reasoning = r
                        chosen = m to r
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNodeWithText("Auto", substring = false).performScrollTo().performClick()
        compose.runOnIdle { assertEquals("auto/sonnet" to "", chosen) }
    }

    @Test
    fun inventoryCanConfirmDisconnectionAfterAnAvailabilityFailure() {
        val inventory = CompletableDeferred<ModelCatalog>()
        compose.setContent {
            CairnTheme {
                SurfaceForTest {
                    ModelPicker(
                        ModelCatalog(connected = true),
                        "saved-model",
                        "",
                        provider = "opencode",
                        savedProvider = "opencode",
                        changeProvider = {},
                        refresh = { inventory.await() },
                        refreshCatalog = { provider ->
                            if (provider == "opencode") null else ModelCatalog(connected = true)
                        },
                    ) { _, _ ->
                    }
                }
            }
        }

        compose.onNodeWithTag("model-picker").performClick()
        val refresh = hasTestTag("refresh-models") and isEnabled()
        compose.waitUntil(10000) { compose.onAllNodes(refresh).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Nom du modèle").assertExists()
        inventory.complete(ModelCatalog(connected = false))

        val cue = hasText("OpenCode a besoin d’une connexion")
        compose.waitUntil(10000) { compose.onAllNodes(cue).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Nom du modèle").assertDoesNotExist()
    }

    @Test
    fun aFailedConnectionCheckKeepsTheConfirmedDisconnectionAcrossReopening() {
        var checks by mutableIntStateOf(0)
        compose.setContent {
            CairnTheme {
                SurfaceForTest {
                    ModelPicker(
                        ModelCatalog(connected = true),
                        "saved-model",
                        "",
                        provider = "opencode",
                        savedProvider = "opencode",
                        changeProvider = {},
                        refreshCatalog = { provider ->
                            if (provider == "opencode") {
                                checks++
                                if (checks == 1) ModelCatalog(connected = false) else null
                            } else ModelCatalog(connected = true)
                        },
                    ) { _, _ ->
                    }
                }
            }
        }

        val picker = compose.onNodeWithTag("model-picker")
        val cue = compose.onNodeWithText("OpenCode a besoin d’une connexion")
        val refresh = hasTestTag("refresh-models") and isEnabled()
        fun awaitCheck(count: Int) {
            compose.waitUntil(10000) {
                val ready = compose.onAllNodes(refresh).fetchSemanticsNodes().isNotEmpty()
                ready && checks >= count
            }
            cue.assertExists()
        }
        picker.performClick()
        awaitCheck(1)

        compose.onNode(refresh).performClick()
        awaitCheck(2)

        compose.onNodeWithText("Terminé").performClick()
        picker.performClick()
        awaitCheck(3)
        compose.onNodeWithText("Nom du modèle").assertDoesNotExist()
    }

    @Test
    fun switchingProvidersLoadsModelsWhileThePreviousRefreshWaits() {
        var provider by mutableStateOf("codex")
        var inventories by mutableStateOf(mapOf("codex" to catalog.copy(connected = true)))
        var holdCodex by mutableStateOf(false)
        val codexWaiting = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        compose.setContent {
            CairnTheme {
                SurfaceForTest {
                    ModelPicker(
                        inventories[provider] ?: ModelCatalog(connected = true),
                        "",
                        "",
                        provider = provider,
                        changeProvider = { provider = it },
                        refreshCatalog = { ModelCatalog(connected = true) },
                        refresh = {
                            val requested = provider
                            if (requested == "codex" && holdCodex) {
                                codexWaiting.complete(Unit)
                                release.await()
                            }
                            val found =
                                if (requested == "antigravity")
                                    ModelCatalog(
                                        connected = true,
                                        models =
                                            listOf(
                                                CodingAgentModel(
                                                    model = "fixture-neon",
                                                    displayName = "Fixture Neon",
                                                )
                                            ),
                                    )
                                else inventories[requested] ?: ModelCatalog(connected = true)
                            inventories = inventories + (requested to found)
                            found
                        },
                    ) { _, _ ->
                    }
                }
            }
        }
        try {
            compose.onNodeWithTag("model-picker").performClick()
            val button = hasTestTag("refresh-models") and isEnabled()
            compose.waitUntil(10000) {
                compose.onAllNodes(button).fetchSemanticsNodes().isNotEmpty()
            }
            compose.runOnIdle { holdCodex = true }
            compose.onNode(button).performClick()
            compose.waitUntil(10000) { codexWaiting.isCompleted }

            val tile = hasText("Antigravity") and hasClickAction() and isEnabled()
            compose.waitUntil(10000) { compose.onAllNodes(tile).fetchSemanticsNodes().isNotEmpty() }
            compose.onNode(tile).performScrollTo().performClick()
            val model =
                hasText("Fixture Neon") and hasAnyAncestor(hasTestTag("model-settings-sheet"))
            compose.waitUntil(10000) {
                compose.onAllNodes(model).fetchSemanticsNodes().isNotEmpty()
            }
        } finally {
            release.complete(Unit)
        }
    }

    @Test
    fun agentsWithoutAnAccountPointToConnectionsInsteadOfBeingOffered() {
        val catalogs =
            mapOf(
                "codex" to catalog.copy(connected = true),
                "claude" to catalog.copy(connected = true),
                "opencode" to ModelCatalog(connected = false),
                // An installation that predates the field still offers the agent.
                "antigravity" to ModelCatalog(connected = true),
            )
        var provider by mutableStateOf("codex")
        var saved by mutableStateOf("codex")
        var owner by mutableStateOf(true)
        var stored by mutableStateOf(catalogs + ("opencode" to ModelCatalog(connected = true)))
        val openCodeRefresh = CompletableDeferred<Unit>()
        var connections = 0
        val refreshed = mutableListOf<String>()
        val tile = { name: String -> hasText(name) and hasClickAction() }
        compose.setContent {
            CairnTheme {
                SurfaceForTest {
                    ModelPicker(
                        stored.getValue(provider),
                        if (provider == "opencode") "saved-model" else "",
                        "",
                        provider = provider,
                        changeProvider = { provider = it },
                        catalogs = stored,
                        savedProvider = saved,
                        refreshCatalog = { name ->
                            if (name == "opencode") openCodeRefresh.await()
                            refreshed += name
                            catalogs.getValue(name).also { stored = stored + (name to it) }
                        },
                        openConnections = if (owner) ({ connections++ }) else null,
                    ) { _, _ ->
                    }
                }
            }
        }
        compose.onNodeWithTag("model-picker").performClick()
        // A previously connected agent cannot be chosen before its refresh confirms it.
        compose.onNodeWithText("OpenCode").assertIsNotEnabled()
        compose.runOnIdle { openCodeRefresh.complete(Unit) }
        compose.runOnIdle {
            assertEquals(setOf("codex", "claude", "opencode", "antigravity"), refreshed.toSet())
        }
        compose.onNode(tile("Antigravity")).assertExists()
        compose.onNode(tile("OpenCode")).assertDoesNotExist()
        compose.onNodeWithTag("unconnected-agents").assertTextContains("OpenCode")
        compose.onNodeWithText("Connecter").performClick()
        compose.runOnIdle { assertEquals(1, connections) }
        compose.onNodeWithTag("model-settings-sheet").assertDoesNotExist()

        // A member cannot open Connections; a chat already on the agent keeps offering it, also
        // after looking at another agent.
        owner = false
        provider = "opencode"
        saved = "opencode"
        compose.onNodeWithTag("model-picker").performClick()
        compose.onNode(tile("OpenCode")).assertExists()
        compose.onNodeWithText("Connexion requise").assertExists()
        compose.onNodeWithText("Le prochain tour a besoin d’une connexion.").assertExists()
        compose
            .onNode(hasText("saved-model") and hasAnyAncestor(hasTestTag("model-settings-sheet")))
            .assertHasNoClickAction()
        compose.onNodeWithTag("unconnected-agents").assertDoesNotExist()
        compose.onNodeWithText("Connecter").assertDoesNotExist()
        compose.onNodeWithText("Ouvrir les connexions").assertDoesNotExist()
        compose.onNode(tile("Codex")).performClick()
        compose.runOnIdle { assertEquals("codex", provider) }
        compose.onNode(tile("OpenCode")).assertExists()
        saved = "codex"
        compose.onNode(tile("OpenCode")).assertDoesNotExist()
        compose.onNodeWithText("Non connecté").assertExists()
    }
}
