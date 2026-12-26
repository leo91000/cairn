package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.ServiceTier
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

/** The beacon session and relayed stream reach the same conversation UI on JVM and device. */
abstract class BackgroundWaitCases {
    @get:Rule val compose = createComposeRule()

    protected open fun capture(name: String) {}

    @Test
    fun stoppingDeferredCleanupUsesTheConversationStopAction() =
        conversation("succeeded", recoveryPending = true) { server, _ ->
            // The conversation can render while installation startup still disables its actions.
            val stop = compose.onNode(hasContentDescription("Arrêter") and isEnabled())
            compose.waitUntil(5000) { stop.isDisplayed() }
            stop.performClick()
            compose.onNodeWithText("Arrêter l’agent ?").assertIsDisplayed()
            compose.onNodeWithText("Confirmer").performClick()
            val request = generateSequence {
                server.takeRequest(2, TimeUnit.SECONDS)
            }
                .firstOrNull { it.method == "POST" && it.path?.endsWith("/stop") == true }
            assertTrue(request?.path?.contains("/api/chats/") == true)
        }

    @Test
    fun endingAnEnvironmentKeepUsesTheConversationAction() =
        conversation("succeeded", kept = true) { server, _ ->
            val notice = compose.onNodeWithTag("environment-keep")
            compose.waitUntil(5000) { notice.isDisplayed() }
            compose.onNodeWithText("Postgres pour la suite").assertIsDisplayed()
            compose.onNodeWithText("Arrêter le maintien").performClick()
            val request = generateSequence {
                server.takeRequest(2, TimeUnit.SECONDS)
            }
                .firstOrNull {
                    it.method == "POST" && it.path?.endsWith("/environment-keep/end") == true
                }
            assertTrue(request?.path?.contains("/api/chats/") == true)
        }

    @Test
    fun aReadOnlyMemberEndsTheEnvironmentKeepLikeStop() =
        conversation("succeeded", kept = true, readOnly = true) { server, _ ->
            val notice = compose.onNodeWithTag("environment-keep")
            compose.waitUntil(5000) { notice.isDisplayed() }
            compose.onNodeWithText("Arrêter le maintien").performClick()
            val request = generateSequence {
                server.takeRequest(2, TimeUnit.SECONDS)
            }
                .firstOrNull {
                    it.method == "POST" && it.path?.endsWith("/environment-keep/end") == true
                }
            assertTrue(request?.path?.contains("/api/chats/") == true)
        }

    @Test
    fun rejectedQuotaSwitchRemainsVisibleAfterOptionsRefresh() =
        conversation("running", quota = true, codingAgentChoices = true, rejectSwitch = true) { _, _
            ->
            clickQuotaAction("Continuer avec Codex")
            // The changed label proves the options response after the POST was rendered.
            compose.waitUntil(5000) {
                compose
                    .onAllNodesWithText("Continuer avec Codex disponible")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Switch refused. Review the accounts.").assertExists()
        }

    @Test
    fun quotaAlternativesRefreshWhenCodexBecomesAvailable() =
        conversation(
            "running",
            quota = true,
            codingAgentChoices = true,
            initialAlternatives = "unavailable",
        ) { _, _ ->
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Continuer avec Codex")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Continuer avec Codex").performScrollTo().assertIsDisplayed()
        }

    @Test
    fun quotaAlternativesRetryAfterAReadFailure() =
        conversation(
            "running",
            quota = true,
            codingAgentChoices = true,
            initialAlternatives = "error",
        ) { _, _ ->
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithText("Continuer avec Codex")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Continuer avec Codex").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Alternatives temporarily unavailable.").assertDoesNotExist()
        }

    @Test
    fun quotaOffersOneClickCodingAgentSwitchForTheCurrentTurn() =
        conversation("running", quota = true, codingAgentChoices = true) { server, _ ->
            compose.waitUntil(5000) {
                compose
                    .onAllNodesWithText("Continuer avec Codex")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Continuer avec Codex").performScrollTo().assertIsDisplayed()
            capture("quota-switch-android")
            clickQuotaAction("Continuer avec Codex")
            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first { it.method == "POST" && it.path?.endsWith("/coding-agent") == true }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            assertTrue(body["provider"] == JsonPrimitive("codex"))
            assertFalse("runId" in body)
            assertTrue(body["turnId"] == JsonPrimitive("quota-turn"))
            assertTrue(body["requestId"]!!.jsonPrimitive.content.isNotBlank())
            clickQuotaAction("Annuler le changement")
            compose.waitUntil(5000) {
                compose
                    .onAllNodes(hasText("Continuer avec Codex") and isEnabled())
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            openResumeModelPicker()
            compose.onNodeWithText("Claude Code").assertIsSelected()
            compose.onNodeWithText("Codex").assertIsNotSelected()
        }

    @Test
    fun recoveredQuotaDoesNotRestoreDuplicateErrors() =
        conversation("succeeded", quota = true) { _, _ ->
            compose.onNodeWithTag("chat-quota").assertDoesNotExist()
            compose.onNodeWithText(SPEND_LIMIT).assertDoesNotExist()
            compose.onNodeWithText("L’agent a rencontré une erreur").assertDoesNotExist()
            compose.onNodeWithText("Exécution en échec").assertDoesNotExist()
        }

    @Test
    fun quotaWaitFoldsDuplicateErrorsAndExpandsOneTechnicalMessage() =
        conversation("running", quota = true) { _, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose
                .onAllNodesWithText("Limite de dépense Claude Code atteinte")
                .assertCountEquals(1)
            compose
                .onNodeWithText("Reprise automatique dès qu’un compte est disponible.")
                .assertIsDisplayed()
            compose.onNode(hasStateDescription("En attente de quota")).assertExists()
            compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
            compose.onNodeWithText("L’agent a rencontré une erreur").assertDoesNotExist()
            compose.onNodeWithText("Exécution en échec").assertDoesNotExist()
            compose.onNodeWithText(SPEND_LIMIT).assertDoesNotExist()
            capture("quota-android-dark")
            compose.onNodeWithText("Détails techniques").performClick()
            compose.onAllNodesWithText(SPEND_LIMIT).assertCountEquals(1)
            compose.onNodeWithText(SPEND_LIMIT).performScrollTo().assertIsDisplayed()
            capture("quota-android-details")
        }

    @Test
    fun laterAdmissionWaitDoesNotRestoreRecoveredQuotaDetails() =
        conversation(
            "queued",
            quota = true,
            history = { _, now ->
                quotaEvents(now) +
                    listOf(
                        ChatEvent(
                            id = 7,
                            createdAt = now,
                            type = "turn.started",
                            text = "",
                            chatId = SAVED_CHAT_ID,
                        ),
                        ChatEvent(
                            id = 8,
                            createdAt = now,
                            type = "turn.completed",
                            text = "",
                            chatId = SAVED_CHAT_ID,
                        ),
                        ChatEvent(
                            id = 9,
                            createdAt = now,
                            type = "status",
                            text = "succeeded",
                            chatId = SAVED_CHAT_ID,
                        ),
                    )
            },
        ) { _, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.onNodeWithText("Quota Claude Code atteint").assertIsDisplayed()
            compose
                .onNodeWithText("La limite de dépense du compte est atteinte.")
                .assertDoesNotExist()
            compose
                .onNodeWithText("Réinitialisation annoncée", substring = true)
                .assertDoesNotExist()
            compose.onNodeWithText("Détails techniques").assertDoesNotExist()
            compose.onNodeWithText(SPEND_LIMIT).assertDoesNotExist()
        }

    @Test
    fun quotaWaitRemainsAutomaticWhileFollowupQueueIsPaused() =
        conversation("running", quota = true, paused = true) { _, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.onNode(hasStateDescription("En pause")).assertExists()
            compose
                .onNodeWithText("Reprise automatique dès qu’un compte est disponible.")
                .assertIsDisplayed()
            compose.onNodeWithText("Reprendre la conversation").assertDoesNotExist()
            compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
        }

    @Test
    fun aMemberWithoutAccessSeesWhyTheConversationStoppedWithoutItsActions() =
        conversation("failed", quota = true, readOnly = true) { _, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.onNodeWithText("Limite de dépense Claude Code atteinte").assertExists()
            compose.onNodeWithText("Reprendre la conversation").assertDoesNotExist()
            compose
                .onNodeWithText(
                    "Demandez au propriétaire de l’installation de vérifier les comptes."
                )
                .assertDoesNotExist()
            compose.onNodeWithText("L’agent a rencontré une erreur").assertDoesNotExist()
        }

    @Test
    fun losingAgentAccessClosesAnOpenQuestionWithoutAnsweringOrWithdrawingIt() {
        val usableAgents = AtomicReference(listOf(MAIN_AGENT_ID))
        val question =
            questionFixture(
                "pending-question",
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                fields =
                    listOf(
                        fieldFixture(
                            "scope",
                            "Quelle portée ?",
                            options = listOf(optionFixture("Un seul module", id = "module")),
                        )
                    ),
            )

        conversation(
            "running",
            questions = listOf(question),
            usableAgents = { usableAgents.get() },
        ) { server, vm ->
            compose.onNodeWithText("1 question · Répondre").performClick()
            compose.onNodeWithText("Un seul module").performClick()
            compose.onNodeWithText("Envoyer la réponse").assertIsEnabled()
            compose.onNodeWithText("Ce n’est plus utile").assertExists()

            usableAgents.set(emptyList())
            compose.runOnIdle { vm.perform { refreshUsableAgents() } }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithTag("conversation-read-only")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Votre réponse").assertDoesNotExist()
            compose.onNodeWithText("Envoyer la réponse").assertDoesNotExist()
            compose.onNodeWithText("Ce n’est plus utile").assertDoesNotExist()
            compose.onNodeWithText("1 question · Répondre").assertDoesNotExist()
            compose
                .onNodeWithText("1 question attend une personne ayant accès à cet agent.")
                .assertExists()

            usableAgents.set(listOf(MAIN_AGENT_ID))
            compose.runOnIdle { vm.perform { refreshUsableAgents() } }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("1 question · Répondre")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithText("Votre réponse").assertDoesNotExist()
            compose.onNodeWithText("Envoyer la réponse").assertDoesNotExist()
            compose.onNodeWithText("Ce n’est plus utile").assertDoesNotExist()

            val requests = List(server.requestCount) { server.takeRequest(5, TimeUnit.SECONDS)!! }
            assertEquals(
                0,
                requests.count {
                    it.method == "POST" &&
                        (it.path?.endsWith("/answer") == true ||
                            it.path?.endsWith("/cancel") == true)
                },
            )
        }
    }

    @Test
    fun savedQuotaFailureOffersManualResumeInsteadOfPromisingAutomaticRecovery() =
        conversation("failed", quota = true, resumableTurn = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.onNodeWithText("Reprendre la conversation").assertExists()
            compose
                .onNodeWithText("Reprise automatique dès qu’un compte est disponible.")
                .assertDoesNotExist()
            compose.onNodeWithContentDescription("Masquer l’erreur").assertDoesNotExist()
            compose.onNodeWithText("L’agent a rencontré une erreur").assertDoesNotExist()
            compose.onNodeWithText("Exécution en échec").assertDoesNotExist()
            clickQuotaAction("Reprendre la conversation")
            val effects = mutableListOf<String>()
            var resumeBody: JsonObject? = null
            compose.waitUntil(10000) {
                compose.waitForIdle()
                var request = server.takeRequest(0, TimeUnit.MILLISECONDS)
                while (request != null) {
                    val path = request.path!!.substringBefore('?')
                    if (
                        request.method == "POST" &&
                            path in
                                listOf(
                                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume",
                                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/pause",
                                )
                    ) {
                        effects.add(path)
                        if (path.endsWith("/resume")) {
                            resumeBody = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
                        }
                    }
                    request = server.takeRequest(0, TimeUnit.MILLISECONDS)
                }
                effects.size == 2
            }
            org.junit.Assert.assertEquals(
                listOf(
                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume",
                    "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/pause",
                ),
                effects,
            )
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                resumeBody!!["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in resumeBody!!)
            org.junit.Assert.assertEquals(
                "quota-turn",
                resumeBody!!["turnId"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun savedCodexQuotaResumeSubmitsChangedModelDefaultEffort() =
        conversation("failed", quota = true, resumeChangedModel = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose
                .onNodeWithText("Reprenez avec un autre compte Codex si disponible.")
                .assertExists()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("GPT-6 Sol").fetchSemanticsNodes().isNotEmpty()
            }
            openResumeModelPicker()
            compose
                .onNode(hasText("GPT-6 Sol") and isSelectable())
                .assertIsSelected()
                .assert(hasText("Défaut conversation", substring = true))
            compose.onNodeWithText("GPT-6 Luna").performScrollTo().performClick()
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Faible"))
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(
                "gpt-6-luna",
                body["selection"]!!.jsonObject["model"]!!.jsonPrimitive.content,
            )
            org.junit.Assert.assertEquals(
                "low",
                body["selection"]!!.jsonObject["reasoning"]!!.jsonPrimitive.content,
            )
            org.junit.Assert.assertEquals(
                "standard",
                body["selection"]!!.jsonObject["speed"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun savedOpenCodeGroupedRouteResumeSubmitsTheExplicitRouteId() =
        conversation("failed", quota = true, resumeRouteSelection = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Sonnet").fetchSemanticsNodes().isNotEmpty()
            }
            openResumeModelPicker()
            compose.onNodeWithText("OpenCode Zen · Crédits").performScrollTo().performClick()
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(
                "opencode/ling-3.1-flash-free",
                body["selection"]!!.jsonObject["model"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun savedOpenCodeAutoRouteResumeSubmitsTheGroupedModelId() =
        conversation(
            "failed",
            quota = true,
            resumeRouteSelection = true,
            resumePinnedRouteSelection = true,
        ) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("Sonnet · OpenCode Zen", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            openResumeModelPicker()
            val pinnedRoute = compose.onNode(hasText("OpenCode Zen · Crédits") and hasClickAction())
            pinnedRoute.assertIsSelected()
            val automaticRoute = compose.onNode(hasText("Auto") and hasClickAction())
            automaticRoute.performClick()
            automaticRoute.assertIsSelected()
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(
                "auto/sonnet",
                body["selection"]!!.jsonObject["model"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun savedCodexQuotaResumeKeepsEmptyInheritedEffortWithoutPickerChanges() =
        conversation("failed", quota = true, resumeInheritedEffort = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("GPT-6 Sol · effort moyen", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertFalse(body.containsKey("selection"))
        }

    @Test
    fun savedCodexQuotaResumePreservesEmptyEffortForSpeedOnlySelection() =
        conversation(
            "failed",
            quota = true,
            resumeInheritedEffort = true,
            resumeInheritedSpeed = true,
        ) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("GPT-6 Sol · effort moyen", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            openResumeModelPicker()
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Moyen"))
            compose
                .onNode(hasText("Standard") and hasAnyAncestor(hasTestTag("speed-options")))
                .performClick()
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Moyen"))
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            val selection = body["selection"]!!.jsonObject
            org.junit.Assert.assertEquals("gpt-6-sol", selection["model"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals("", selection["reasoning"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(
                "standard",
                selection["speed"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun savedCodexQuotaResumeUsesExplicitSameModelDefaultEffort() =
        conversation("failed", quota = true, resumeSameModelDefault = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("GPT-6 Sol · effort élevé", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            openResumeModelPicker()
            compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(1f)
            }
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Moyen"))
            compose
                .onNode(hasText("Standard") and hasAnyAncestor(hasTestTag("speed-options")))
                .performClick()
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Moyen"))
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            val selection = body["selection"]!!.jsonObject
            org.junit.Assert.assertEquals("gpt-6-sol", selection["model"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals("medium", selection["reasoning"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals("standard", selection["speed"]!!.jsonPrimitive.content)
        }

    @Test
    fun savedCodexQuotaResumeKeepsExplicitEffortOverModelDefault() =
        conversation("failed", quota = true, resumeExplicitEffort = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("GPT-6 Sol · effort élevé", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            openResumeModelPicker()
            compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(0f)
            }
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Faible"))
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(
                "gpt-6-sol",
                body["selection"]!!.jsonObject["model"]!!.jsonPrimitive.content,
            )
            org.junit.Assert.assertEquals(
                "low",
                body["selection"]!!.jsonObject["reasoning"]!!.jsonPrimitive.content,
            )
        }

    @Test
    fun savedCodexQuotaResumeClearsDefaultIntentWhenReturningToConversationModel() =
        conversation("failed", quota = true, resumeResetIntent = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            compose.waitUntil(10000) {
                compose
                    .onAllNodes(
                        hasTestTag("model-picker") and
                            hasContentDescription("GPT-6 Sol · effort élevé", substring = true)
                    )
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            openResumeModelPicker()
            compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(1f)
            }
            compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(2f)
            }
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertFalse(body.containsKey("selection"))
        }

    @Test
    fun prelaunchQuotaFailureUsesOrdinaryResumeWithoutSavedSelection() =
        conversation("failed", quota = true, resumePrelaunch = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            org.junit.Assert.assertEquals(
                "6cc6efab-10af-54c7-a91b-dcff664166a1",
                body["chatId"]!!.jsonPrimitive.content,
            )
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertFalse(body.containsKey("selection"))
        }

    @Test
    fun savedCodexResumeKeepsUntouchedBlankModelWhenNothingChanges() =
        conversation("failed", quota = true, resumeBlankModelNoChange = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            assertFalse("runId" in body)
            org.junit.Assert.assertEquals("quota-turn", body["turnId"]!!.jsonPrimitive.content)
            org.junit.Assert.assertFalse(body.containsKey("selection"))
        }

    @Test
    fun savedCodexResumePreservesBlankModelForSpeedOnlyChange() =
        conversation("failed", quota = true, resumeBlankModelSpeedOnly = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            openResumeModelPicker()
            compose.onNode(hasText("GPT-6 Sol") and isSelectable()).assertIsSelected()
            compose
                .onNode(hasText("Standard") and hasAnyAncestor(hasTestTag("speed-options")))
                .performClick()
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            val selection = body["selection"]!!.jsonObject
            org.junit.Assert.assertEquals("", selection["model"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(true, selection["preserveModel"]!!.jsonPrimitive.boolean)
            org.junit.Assert.assertEquals("", selection["reasoning"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals("standard", selection["speed"]!!.jsonPrimitive.content)
        }

    @Test
    fun savedCodexResumePreservesBlankModelForReasoningOnlyChange() =
        conversation("failed", quota = true, resumeBlankModelReasoning = true) { server, _ ->
            compose.onNodeWithTag("chat-quota").assertIsDisplayed()
            openResumeModelPicker()
            compose.onNode(hasText("GPT-6 Sol") and isSelectable()).assertIsSelected()
            compose.onNodeWithTag("reasoning-slider").performSemanticsAction(
                SemanticsActions.SetProgress
            ) {
                it(2f)
            }
            compose.onNodeWithTag("reasoning-slider").assert(hasStateDescription("Élevé"))
            compose.onNodeWithText("Terminé").performClick()
            clickQuotaAction("Reprendre la conversation")

            val request = generateSequence {
                server.takeRequest(5, TimeUnit.SECONDS)
            }
                .first {
                    it.method == "POST" &&
                        it.path?.endsWith("/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume") ==
                            true
                }
            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            val selection = body["selection"]!!.jsonObject
            org.junit.Assert.assertEquals("", selection["model"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals(true, selection["preserveModel"]!!.jsonPrimitive.boolean)
            org.junit.Assert.assertEquals("high", selection["reasoning"]!!.jsonPrimitive.content)
            org.junit.Assert.assertEquals("standard", selection["speed"]!!.jsonPrimitive.content)
        }

    private fun clickQuotaAction(label: String) {
        // The quota card can render while installation startup still disables its actions.
        val enabledAction = hasText(label) and isEnabled()
        compose.waitUntil(10000) {
            compose.onAllNodes(enabledAction).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(enabledAction).performScrollTo().assertIsDisplayed().performClick()
    }

    private fun openResumeModelPicker() {
        // The quota card can render while installation startup still disables the picker.
        val picker = compose.onNode(hasTestTag("model-picker") and isEnabled())
        compose.waitUntil(10000) { picker.isDisplayed() }
        picker.performClick()
    }

    @Test
    fun relayedBackgroundWaitReplacesWorking() =
        conversation("running") { _, _ ->
            compose.onNodeWithTag("agent-waiting").assertExists()
            compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
            compose
                .onNodeWithTag("agent-waiting")
                .assert(
                    hasContentDescription(
                        "En attente d’une tâche en arrière-plan : Vérifier la CI. L’agent reprend quand elle se termine."
                    )
                )
            compose.onNode(hasStateDescription("Tâche en arrière-plan")).assertExists()
        }

    @Test
    fun headerNamesABackgroundWaitWithoutAWorkingLabel() {
        compose.setContent {
            CairnTheme {
                ConversationHeader(
                    title = "Conversation de test",
                    project = null,
                    status = "Tâche en arrière-plan",
                    choose = {},
                    actions = {},
                )
            }
        }
        // The agent waits rather than works: the header says so, without a running label or timer.
        compose.onNodeWithText("Tâche en arrière-plan", useUnmergedTree = true).assertDoesNotExist()
        // TalkBack reads it with the conversation button, whose description stays its title.
        compose
            .onNode(
                hasContentDescription("Titre de la conversation : Conversation de test") and
                    hasStateDescription("Tâche en arrière-plan")
            )
            .assertExists()
        compose
            .onAllNodesWithText("travaille", substring = true, useUnmergedTree = true)
            .assertCountEquals(0)
    }

    @Test
    fun failedResponseBannerCanBeDismissed() =
        conversation("failed") { _, _ ->
            val message =
                "La réponse s’est arrêtée avant la fin. Envoyez un message pour continuer."
            compose.onNodeWithText(message).assertIsDisplayed()
            compose
                .onNode(
                    hasStateDescription("Échec") and
                        hasAnyAncestor(hasTestTag("conversation-header")),
                    useUnmergedTree = true,
                )
                .assertExists()
            compose.onAllNodesWithTag("agent-waiting").assertCountEquals(0)
            compose.onNodeWithContentDescription("Masquer l’erreur").performClick()
            compose.onNodeWithText(message).assertDoesNotExist()
        }

    @Test
    fun scheduledSleepDisplaysAutomaticResumeWithoutWorkingIndicator() =
        conversation("succeeded", sleeping = true) { _, _ ->
            compose.onNode(hasStateDescription("Attente programmée")).assertExists()
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose.onNodeWithText("Reprise dans 7 min", substring = true).assertExists()
            compose.onNodeWithContentDescription("Fermer le panneau").performClick()
            compose.waitUntil(5000) {
                compose.onAllNodesWithTag("conversation-panel").fetchSemanticsNodes().isEmpty()
            }
            // The scheduling is outside the loaded history: the pending wait still has its card.
            compose.onNodeWithTag("chat-wait").assertIsDisplayed()
            compose.onNodeWithText("Reprise à ", substring = true).assertIsDisplayed()
            compose.onNodeWithText("dans 7 min").assertIsDisplayed()
            compose.onNodeWithText("Mettre en pause").assertIsDisplayed()
            compose.onNodeWithText("Répondre maintenant annule l’attente").assertExists()
            compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
            compose.onAllNodesWithTag("agent-waiting").assertCountEquals(0)
            compose.onNodeWithContentDescription("Arrêter").assertExists()
        }

    @Test
    fun compactWaitShowsTheRemainingJobAndOpensItsGitHubLinks() {
        val now = System.currentTimeMillis()
        val condition = buildJsonObject {
            put("type", "group")
            put("mode", "all")
            putJsonArray("conditions") {
                addJsonObject {
                    put("type", "job_finished")
                    put("jobId", "android")
                }
                addJsonObject {
                    put("type", "github_workflow")
                    put("pluginId", "github")
                    put("runId", 42)
                    put("headSha", "abcd1234")
                }
            }
        }
        val members = buildJsonArray {
            addJsonObject {
                putJsonObject("display") {
                    put("title", "Tests Android")
                    put("short", "Tests Android")
                }
                putJsonObject("observation") {
                    put("type", "job_finished")
                    put("state", "completed")
                    putJsonObject("jobResult") {
                        putJsonObject("receipt") {
                            put("exitCode", 0)
                            put("elapsedMs", 292578)
                        }
                    }
                }
            }
            addJsonObject {
                putJsonObject("display") {
                    put("title", "GitHub Actions")
                    put("short", "GitHub Actions")
                    putJsonArray("details") {
                        add("fixture/repo")
                        add("PR #7")
                    }
                }
            }
        }
        val wakeup =
            wakeupFixture(
                "wait",
                "message",
                "Validation finale",
                600,
                now,
                now + 600000,
                condition = condition,
                members = members,
            )
        val opened = mutableListOf<String>()
        val handler =
            object : androidx.compose.ui.platform.UriHandler {
                override fun openUri(uri: String) {
                    opened += uri
                }
            }
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(
                    LocalLiveWait provides LiveWait(wakeup, false),
                    androidx.compose.ui.platform.LocalUriHandler provides handler,
                ) {
                    WaitCard(ActivityWait(wakeup))
                }
            }
        }
        compose.onNodeWithText("1/2").assertIsDisplayed()
        compose.onNodeWithText("Validation finale").assertDoesNotExist()
        compose.onNodeWithText("PR #7").performClick()
        compose.onNodeWithText("Actions #42").performClick()
        compose.runOnIdle {
            assertEquals(
                listOf(
                    "https://github.com/fixture/repo/pull/7",
                    "https://github.com/fixture/repo/actions/runs/42",
                ),
                opened,
            )
        }
        compose.onNodeWithTag("wait-summary").performClick()
        compose.onNodeWithText("fixture/repo · abcd123").assertIsDisplayed()
        compose.onNodeWithText("4 min 53 s").assertIsDisplayed()
        compose.onNodeWithText("Tests Android").assertIsDisplayed()
        compose.onNodeWithText("Validation finale").assertIsDisplayed()
    }

    @Test
    fun conditionWaitShowsResultAndDeadlineWithoutWorkingIndicator() =
        conversation("succeeded", conditional = true) { _, _ ->
            compose.onNode(hasStateDescription("Attente programmée")).assertExists()
            compose.onNodeWithContentDescription("Panneau de la conversation").performClick()
            compose.onNodeWithText("Résultat attendu · 7 min max", substring = true).assertExists()
            compose.onNodeWithContentDescription("Fermer le panneau").performClick()
            compose.waitUntil(5000) {
                compose.onAllNodesWithTag("conversation-panel").fetchSemanticsNodes().isEmpty()
            }
            compose.onNodeWithTag("chat-wait").assertIsDisplayed()
            compose.onNodeWithText("Attente de la fin d’une tâche déléguée").assertIsDisplayed()
            compose.onNodeWithText("7 min max").assertIsDisplayed()
            compose.onAllNodesWithTag("agent-working").assertCountEquals(0)
            compose.onAllNodesWithTag("agent-waiting").assertCountEquals(0)
            compose.onNodeWithContentDescription("Arrêter").assertExists()
        }

    @Test fun scheduledWaitFollowsTheTurnAndClampsItsReason() = scheduledWaitFollowsTheTurn(false)

    @Test fun scheduledWaitFollowsALateTurnStart() = scheduledWaitFollowsTheTurn(true)

    private fun scheduledWaitFollowsTheTurn(lateStart: Boolean) {
        val reason =
            List(12) {
                    "Vérifier Quality et Android sur la PR, corriger les échecs puis poursuivre."
                }
                .joinToString(" ")
        conversation(
            "succeeded",
            conditional = true,
            reason = reason,
            history = { wakeup, now ->
                fun message(id: Long, text: String) =
                    ChatEvent(
                        id = id,
                        createdAt = now - 20_000 + id,
                        type = "item.completed",
                        text = "",
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                mapOf(
                                    "item" to
                                        buildJsonObject {
                                            put("id", "message-$id")
                                            put("type", "agent_message")
                                            put("text", text)
                                        }
                                )
                            ),
                    )
                listOf(
                    ChatEvent(
                        id = 1,
                        createdAt = now - 30_000,
                        type = "turn.started",
                        text = "",
                        payload = kotlinx.serialization.json.JsonObject(emptyMap()),
                    ),
                    message(2, "Lot poussé dans la PR."),
                    ChatEvent(
                        id = 3,
                        createdAt = now - 15_000,
                        type = "chat.wait",
                        text = reason,
                        payload =
                            kotlinx.serialization.json.JsonObject(
                                wireJson.encodeToJsonElement(wakeup!!).jsonObject
                            ),
                    ),
                    ChatEvent(
                        id = 4,
                        createdAt = now - 10_000,
                        type = if (lateStart) "turn.started" else "diagnostic",
                        text = "",
                        payload = kotlinx.serialization.json.JsonObject(emptyMap()),
                    ),
                    message(5, "CI en cours, reprise programmée pour la vérifier."),
                    ChatEvent(
                        id = 6,
                        createdAt = now - 5_000,
                        type = "turn.completed",
                        text = "",
                        payload = kotlinx.serialization.json.JsonObject(emptyMap()),
                    ),
                )
            },
        ) { _, _ ->
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Agent principal").fetchSemanticsNodes().size == 2
            }
            // Messages render as rich text: each reply's author line marks where it starts.
            val replies =
                compose.onAllNodesWithText("Agent principal").fetchSemanticsNodes().map {
                    it.boundsInRoot
                }
            val card = compose.onNodeWithTag("chat-wait").fetchSemanticsNode().boundsInRoot
            // The wait starts once the turn ends: its card follows the agent's last reply.
            assertTrue(replies.all { card.top > it.bottom })
            compose.onNodeWithText("Voir plus").assertExists()
        }
    }

    @Test
    fun longWaitReasonIsClampedUntilExpanded() {
        val reason = List(40) { "Vérifier la CI puis poursuivre le lot suivant." }.joinToString(" ")
        val wakeup = wakeupFixture("wait", "message", reason, 60, 1, 60001)
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides LiveWait(wakeup, paused = false)) {
                    // On a compact phone the expanded reason can fill the conversation viewport.
                    Box(
                        Modifier.safeDrawingPadding()
                            .sizeIn(maxWidth = 360.dp, maxHeight = 640.dp)
                            .verticalScroll(rememberScrollState())
                    ) {
                        WaitCard(ActivityWait(wakeup))
                    }
                }
            }
        }

        compose.onNodeWithText("Voir plus").assertIsDisplayed().performClick()
        compose.onNodeWithText("Voir moins").performScrollTo().assertIsDisplayed().performClick()
        compose.onNodeWithText("Voir plus").assertIsDisplayed()
    }

    @Test
    fun aTurnBlockingItsReadyWaitOffersAnExplicitResume() {
        val wakeup = wakeupFixture("wait", "message", "Attendre la suite de tests", 60, 1, 60001)
        fun resume(state: String) =
            build.cairn.contracts.ChatWaitResume(
                idleSince = 1,
                requestedAt = null,
                state = state,
                wakeupId = "wait",
            )
        val requested = AtomicReference<String?>(null)
        var recorded by mutableStateOf(ActivityWait(wakeup))
        var live by
            mutableStateOf(
                LiveWait(wakeup, paused = false, resume = resume("waiting_for_turn")) {
                    requested.set(it)
                }
            )
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides live) {
                    // The conversation scrolls: a long explanation never hides the action.
                    androidx.compose.foundation.layout.Column(
                        Modifier.verticalScroll(rememberScrollState())
                    ) {
                        WaitCard(recorded)
                    }
                }
            }
        }
        // The turn may still end by itself: nothing to stop yet.
        compose.onNodeWithText("Prêt à reprendre", substring = true).assertExists()
        compose.onNodeWithTag("chat-wait-resume").assertDoesNotExist()
        compose.runOnIdle { live = live.copy(resume = resume("blocked")) }
        compose.onNodeWithText("Le tour précédent bloque la reprise").assertExists()
        val resumeWait = live.resumeWait
        compose.runOnIdle { live = live.copy(resumeWait = null) }
        compose.onNodeWithText("Le tour précédent bloque la reprise").assertExists()
        compose.onNodeWithTag("chat-wait-resume").assertDoesNotExist()
        compose.runOnIdle { live = live.copy(resumeWait = resumeWait) }
        compose.onNodeWithTag("chat-wait-resume").performScrollTo().assertIsDisplayed()
        capture("blocked-wait-android")
        compose.onNodeWithTag("chat-wait-resume").performClick()
        compose.runOnIdle { assertEquals("wait", requested.get()) }
        compose.runOnIdle { live = live.copy(resume = resume("stopping")) }
        compose.onNodeWithText("Arrêt du tour précédent pour reprendre").assertExists()
        compose.onNodeWithTag("chat-wait-resume").assertDoesNotExist()
        compose.runOnIdle { live = live.copy(paused = true) }
        compose.onNodeWithText("Reprise demandée").assertExists()
        compose.onNodeWithText("Cairn conserve le résultat.", substring = true).assertExists()
        compose.onNodeWithTag("chat-wait-resume").assertDoesNotExist()
        fun result(logTail: String? = null) = buildJsonObject {
            put("type", "job_finished")
            put("state", "completed")
            put("jobId", "target")
            put(
                "jobResult",
                buildJsonObject {
                    put("state", "finished")
                    put(
                        "receipt",
                        buildJsonObject {
                            put("exitCode", 0)
                            put("elapsedMs", 2000)
                            if (logTail != null) put("logTail", logTail)
                        },
                    )
                },
            )
        }
        val observed = wakeup.withWaitProgress(observation = result())
        compose.runOnIdle {
            recorded =
                ActivityWait(
                    wakeup,
                    observation = result("Journal conservé"),
                    observed = true,
                    resumedAt = 60002,
                )
            live = live.copy(wakeup = observed, paused = true, resume = resume("environment_lost"))
        }
        compose.onNodeWithText("L’environnement précédent est indisponible").assertExists()
        compose.onNodeWithText("Le travail de fond est terminé", substring = true).assertExists()
        compose.onNodeWithText("Code 0", substring = true).assertExists()
        compose.onNodeWithText("Journal conservé", substring = true).assertDoesNotExist()
        compose.onNodeWithTag("chat-wait-resume").assertDoesNotExist()
    }

    @Test
    fun resolvedWaitHonorsPauseAndCancellationUntilItResumes() {
        val wakeup =
            wakeupFixture(
                "wait",
                "message",
                "Attendre les checks",
                60,
                1,
                60001,
                condition =
                    buildJsonObject {
                        put("type", "github_pr_checks")
                        put("pluginId", "github")
                        put("prNumber", 1)
                    },
                display =
                    buildJsonObject {
                        put("title", "Waiting for required checks on PR #1")
                        put("short", "PR #1 checks")
                        putJsonArray("details") {}
                    },
            )
        // The plugin words its result; the app shows it as given.
        val observation = buildJsonObject {
            put("state", "completed")
            put("type", "github_pr_checks")
            put("pluginId", "github")
            put("conclusion", "success")
            putJsonObject("display") {
                put("tone", "ok")
                put("title", "Required checks passed")
                put("detail", "1 check")
            }
        }
        val resolved = ActivityWait(wakeup, observation, observed = true)
        var wait by mutableStateOf(resolved)
        var live by mutableStateOf(LiveWait(wakeup, paused = false))
        compose.setContent {
            CairnTheme { CompositionLocalProvider(LocalLiveWait provides live) { WaitCard(wait) } }
        }
        compose
            .onNodeWithText("Reprise selon la capacité disponible", substring = true)
            .assertExists()
        compose.runOnIdle { live = live.copy(paused = true) }
        compose
            .onNodeWithText("Reprise quand vous reprendrez la conversation", substring = true)
            .assertExists()
        compose
            .onNodeWithText("Reprise selon la capacité disponible", substring = true)
            .assertDoesNotExist()
        compose.runOnIdle { live = LiveWait(null, paused = false) }
        compose.onNodeWithText("Attente annulée", substring = true).assertExists()
        compose.runOnIdle { wait = resolved.copy(ended = "cancelled") }
        compose.onNodeWithText("Attente annulée", substring = true).assertExists()
        compose.runOnIdle { wait = resolved.copy(ended = "replaced") }
        compose
            .onNodeWithText("Remplacée par un nouvel appel d’attente", substring = true)
            .assertExists()
        compose.runOnIdle { wait = resolved.copy(resumedAt = 1000) }
        compose.onNodeWithText("Required checks passed").assertExists()
        compose.onNodeWithText("PR #1 checks", substring = true).assertExists()
        compose.runOnIdle { wait = ActivityWait(null, observation, observed = true) }
        compose.onNodeWithText("Le résultat était déjà disponible", substring = true).assertExists()
    }

    @Test
    fun completedTimeAndExternalTimeoutHaveDifferentCards() {
        val reached = buildJsonObject {
            put("state", "completed")
            put("type", "time")
            put("wakeAt", 1000)
        }
        val timedOut = buildJsonObject { put("state", "timed_out") }
        compose.setContent {
            CairnTheme {
                androidx.compose.foundation.layout.Column {
                    WaitCard(ActivityWait(null, reached, observed = true))
                    WaitCard(ActivityWait(null, timedOut, observed = true))
                }
            }
        }
        compose.onNodeWithText("Échéance atteinte").assertExists()
        compose.onNodeWithText("Heure prévue", substring = true).assertExists()
        compose.onNodeWithText("Échéance atteinte sans résultat").assertExists()
    }

    @Test
    fun explicitImmediateResultReplacesPendingWaitWithChangedWording() {
        val wakeup =
            wakeupFixture(
                "wake",
                "message",
                "Attente initiale",
                60,
                0,
                60000,
                condition =
                    buildJsonObject {
                        put("type", "task_finished")
                        put("chatId", "dependency")
                    },
            )
        val observation = buildJsonObject {
            put("immediate", true)
            put("reason", "Revue terminée")
            put("state", "completed")
            put("type", "task_finished")
            put("chatId", "dependency")
            put("status", "succeeded")
        }
        val waits =
            fixtureEntries(
                    listOf(
                        ChatEvent(
                            id = 1,
                            createdAt = 1,
                            type = "chat.wait",
                            text = "",
                            payload =
                                kotlinx.serialization.json.JsonObject(
                                    wireJson.encodeToJsonElement(wakeup).jsonObject
                                ),
                        ),
                        ChatEvent(
                            id = 2,
                            createdAt = 2,
                            type = "chat.wait_ready",
                            text = "Result available",
                            payload = kotlinx.serialization.json.JsonObject(observation),
                        ),
                    ),
                    chat = true,
                )
                .mapNotNull { it.wait }
        compose.setContent {
            CairnTheme {
                androidx.compose.foundation.layout.Column { waits.forEach { WaitCard(it) } }
            }
        }
        compose.onAllNodesWithTag("chat-wait").assertCountEquals(2)
        compose
            .onNodeWithText("Remplacée par un nouvel appel d’attente", substring = true)
            .assertExists()
        compose.onNodeWithText("Le résultat était déjà disponible", substring = true).assertExists()
        compose.onNodeWithText("Revue terminée", substring = true).assertExists()
        compose.onNodeWithText("La tâche est terminée").assertExists()
    }

    private fun conversation(
        status: String,
        sleeping: Boolean = false,
        conditional: Boolean = false,
        quota: Boolean = false,
        resumeSelection: Boolean = false,
        resumeChangedModel: Boolean = false,
        resumeInheritedEffort: Boolean = false,
        resumeInheritedSpeed: Boolean = false,
        resumeSameModelDefault: Boolean = false,
        resumeExplicitEffort: Boolean = false,
        resumeResetIntent: Boolean = false,
        resumeBlankModelNoChange: Boolean = false,
        resumeBlankModelSpeedOnly: Boolean = false,
        resumeBlankModelReasoning: Boolean = false,
        resumePrelaunch: Boolean = false,
        resumeRouteSelection: Boolean = false,
        resumePinnedRouteSelection: Boolean = false,
        resumableTurn: Boolean = false,
        codingAgentChoices: Boolean = false,
        initialAlternatives: String? = null,
        rejectSwitch: Boolean = false,
        paused: Boolean = false,
        // A member who cannot use the conversation's agent.
        readOnly: Boolean = false,
        questions: List<ChatQuestion> = emptyList(),
        usableAgents: (() -> List<String>)? = null,
        reason: String = "Attendre la CI",
        history: ((ChatWakeup?, Long) -> List<ChatEvent>)? = null,
        recoveryPending: Boolean = false,
        // The agent kept its environment after the turn.
        kept: Boolean = false,
        check: (MockWebServer, CairnViewModel) -> Unit,
    ) {
        MockWebServer().use { server ->
            val now = System.currentTimeMillis()
            val hasResumeSelection =
                resumeSelection ||
                    resumeChangedModel ||
                    resumeInheritedEffort ||
                    resumeSameModelDefault ||
                    resumeExplicitEffort ||
                    resumeResetIntent ||
                    resumeBlankModelNoChange ||
                    resumeBlankModelSpeedOnly ||
                    resumeBlankModelReasoning ||
                    resumeRouteSelection
            val hasSavedTurn = hasResumeSelection || resumableTurn || resumePrelaunch
            val chat =
                Chat(
                    id = "6cc6efab-10af-54c7-a91b-dcff664166a1",
                    title = "Conversation de test",
                    agentId = MAIN_AGENT_ID,
                    agentName = "Agent principal",
                    paused = paused,
                    questions = questions,
                    environmentKeep =
                        if (kept)
                            build.cairn.contracts.ChatEnvironmentKeep(
                                until = now + 3_600_000,
                                reason = "Postgres pour la suite",
                                keptAt = now,
                            )
                        else null,
                    execution =
                        ConversationExecution(
                            chatId = SAVED_CHAT_ID,
                            status = status,
                            executionBackend = if (recoveryPending) "firecracker" else null,
                            nativeCleanupPending = recoveryPending.takeIf { it },
                            recoveryPending = recoveryPending,
                            startedAt = now - 60_000,
                            resumeAvailable = hasSavedTurn && !resumePrelaunch,
                            sessionId =
                                if (hasSavedTurn && !resumePrelaunch) "saved-session" else null,
                            chatExecution =
                                if (hasSavedTurn) ChatExecution(messageId = "quota-turn") else null,
                            snapshot =
                                Snapshot(
                                    agent =
                                        Agent(
                                            exclusiveNodes = emptyList(),
                                            plugins = emptyList(),
                                            id = "00000000-0000-4000-8000-000000000000",
                                            name = "",
                                            revision = "",
                                            createdAt = 0,
                                            access =
                                                AccessPolicy(
                                                    mcpTools =
                                                        build.cairn.contracts.McpTools(emptyMap()),
                                                    projects = null,
                                                    skills = null,
                                                    mcps = null,
                                                ),
                                            provider =
                                                if (resumeRouteSelection) "opencode"
                                                else if (
                                                    quota &&
                                                        !resumePrelaunch &&
                                                        !resumeSelection &&
                                                        !resumeChangedModel &&
                                                        !resumeInheritedEffort &&
                                                        !resumeSameModelDefault &&
                                                        !resumeExplicitEffort &&
                                                        !resumeResetIntent &&
                                                        !resumeBlankModelNoChange &&
                                                        !resumeBlankModelSpeedOnly &&
                                                        !resumeBlankModelReasoning
                                                )
                                                    "claude"
                                                else "codex",
                                            model =
                                                when {
                                                    resumePinnedRouteSelection ->
                                                        "opencode/ling-3.1-flash-free"
                                                    resumeRouteSelection -> "auto/sonnet"
                                                    resumeChangedModel ||
                                                        resumeInheritedEffort ||
                                                        resumeSameModelDefault ||
                                                        resumeExplicitEffort ||
                                                        resumeResetIntent -> "gpt-6-sol"
                                                    else -> ""
                                                },
                                            reasoning =
                                                when {
                                                    resumeRouteSelection -> "medium"
                                                    resumeSelection -> "high"
                                                    resumeChangedModel -> "high"
                                                    resumeSameModelDefault ||
                                                        resumeExplicitEffort ||
                                                        resumeResetIntent -> "high"
                                                    else -> ""
                                                },
                                            speed =
                                                if (
                                                    resumeSelection ||
                                                        resumeChangedModel ||
                                                        resumeInheritedSpeed ||
                                                        resumeSameModelDefault ||
                                                        resumeExplicitEffort ||
                                                        resumeResetIntent ||
                                                        resumeBlankModelSpeedOnly
                                                )
                                                    "priority"
                                                else "",
                                        ),
                                    task =
                                        build.cairn.contracts.ConversationTaskSnapshot(
                                            agentId = build.cairn.app.data.MAIN_AGENT_ID,
                                            id = "00000000-0000-4000-8000-000000000003",
                                            name = "Fixture",
                                            prompt = "Fixture",
                                        ),
                                ),
                            accountWaitReason =
                                when {
                                    quota && status == "running" ->
                                        "Usage exhausted. Waiting for an available Claude Code account to resume."
                                    quota && status == "queued" ->
                                        "Waiting for a Claude Code account with available usage."
                                    else -> null
                                },
                            error = if (quota && status == "failed") SPEND_LIMIT else null,
                        ),
                    wakeup =
                        if (sleeping || conditional)
                            wakeupFixture(
                                "wake",
                                "message",
                                reason,
                                420,
                                now,
                                now + 420000,
                                condition =
                                    if (conditional)
                                        buildJsonObject {
                                            put("type", "task_finished")
                                            put("chatId", "other-chat")
                                        }
                                    else null,
                            )
                        else null,
                )
            val waiting =
                ChatEvent(
                    id = 1,
                    createdAt = now - 30_000,
                    type = "turn.waiting",
                    text = "",
                    payload =
                        kotlinx.serialization.json.JsonObject(
                            mapOf(
                                "tasks" to
                                    buildJsonArray {
                                        addJsonObject { put("description", "Vérifier la CI") }
                                    }
                            )
                        ),
                )
            val batch =
                wireJson.encodeToString(
                    timelineBatch(
                            history?.invoke(chat.wakeup, now)
                                ?: if (quota) quotaEvents(now) else listOf(waiting),
                            LiveState(chat = chat),
                            true,
                            false,
                        )
                        .let { if (quota) quotaCards(it) else it }
                )
            server.dispatcher =
                object : Dispatcher() {
                    @Volatile var switching = false
                    @Volatile var switchRejected = false
                    var alternativesReads = 0

                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path!!.substringBefore('?')
                        if (kept && path.endsWith("/environment-keep/end"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(wireJson.encodeToString(chat))
                        if (recoveryPending && path.endsWith("/stop"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(
                                    wireJson.encodeToString(
                                        chat.copy(
                                            paused = true,
                                            execution =
                                                chat.execution?.copy(
                                                    status = "cancelled",
                                                    recoveryPending = false,
                                                ),
                                        )
                                    )
                                )
                        if (codingAgentChoices && path.endsWith("/stop")) {
                            switching = false
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody("{}")
                        }
                        if (codingAgentChoices && path.endsWith("/coding-agent")) {
                            if (request.method == "POST" && rejectSwitch) {
                                switchRejected = true
                                return MockResponse()
                                    .setResponseCode(409)
                                    .setHeader("Content-Type", "application/json")
                                    .setBody("""{"error":"Switch refused. Review the accounts."}""")
                            }
                            if (request.method == "GET" && alternativesReads++ == 0) {
                                if (initialAlternatives == "error")
                                    return MockResponse()
                                        .setResponseCode(500)
                                        .setHeader("Content-Type", "application/json")
                                        .setBody(
                                            """{"error":"Alternatives temporarily unavailable."}"""
                                        )
                                if (initialAlternatives == "unavailable")
                                    return MockResponse()
                                        .setHeader("Content-Type", "application/json")
                                        .setBody(
                                            """{"turnId":"quota-turn","provider":"claude","choices":[]}"""
                                        )
                            }
                            if (request.method == "POST") switching = true
                            val progress =
                                if (switching) ""","switching":{"provider":"codex","error":null}"""
                                else ""
                            val label = if (switchRejected) "Codex disponible" else "Codex"
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(
                                    if (request.method == "POST") "{}"
                                    else
                                        """{"turnId":"quota-turn","provider":"claude","choices":[{"provider":"codex","label":"$label"}]$progress}"""
                                )
                        }
                        if (hasResumeSelection && path.endsWith("/coding-agent"))
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(
                                    """{"turnId":"quota-turn","provider":"${if (resumeRouteSelection) "opencode" else "codex"}","choices":[]}"""
                                )

                        if (
                            path ==
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/stream"
                        )
                            return MockResponse()
                                .setHeader("Content-Type", "text/event-stream")
                                .apply {
                                    val initial = "event: batch\nid: 1\ndata: $batch\n\n"
                                    if (quota) {
                                        // Keep the real SSE reader connected while inspecting the
                                        // card.
                                        setBody(initial + ": keepalive\n".repeat(100_000))
                                        throttleBody(
                                            initial.toByteArray().size.toLong(),
                                            250,
                                            TimeUnit.MILLISECONDS,
                                        )
                                    } else setBody(initial)
                                }

                        val body =
                            when (path) {
                                "/api/account/session" ->
                                    beaconAccountFixture().let {
                                        if (usableAgents == null) it
                                        else it.replace("\"role\":\"owner\"", "\"role\":\"member\"")
                                    }
                                "/api/installations" ->
                                    beaconInstallationsFixture().let {
                                        if (usableAgents == null) it
                                        else it.replace("\"role\":\"owner\"", "\"role\":\"member\"")
                                    }
                                "/api/installations/fixture/api/usable-agents" ->
                                    wireJson.encodeToString(
                                        build.cairn.contracts.UsableAgentsOutput(
                                            usableAgents?.invoke().orEmpty()
                                        )
                                    )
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
                                                    name = "Agent principal",
                                                    model =
                                                        if (resumeChangedModel) "gpt-6-sol" else "",
                                                    reasoning =
                                                        if (resumeChangedModel) "high" else "",
                                                )
                                            )
                                        )
                                    )
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1" ->
                                    wireJson.encodeToString(chat)
                                "/api/installations/fixture/api/overview" ->
                                    installationOverviewFixture()
                                "/api/installations/fixture/api/codex/models" ->
                                    wireJson.encodeToString(
                                        ModelCatalog(
                                            connected = true,
                                            models =
                                                listOf(
                                                    CodingAgentModel(
                                                        model = "gpt-6-sol",
                                                        displayName = "GPT-6 Sol",
                                                        isDefault = true,
                                                        defaultReasoningEffort = "medium",
                                                        supportedReasoningEfforts =
                                                            listOf(
                                                                ReasoningOption(
                                                                    reasoningEffort = "low"
                                                                ),
                                                                ReasoningOption(
                                                                    reasoningEffort = "medium"
                                                                ),
                                                                ReasoningOption(
                                                                    reasoningEffort = "high"
                                                                ),
                                                            ),
                                                        serviceTiers =
                                                            if (
                                                                resumeBlankModelSpeedOnly ||
                                                                    resumeResetIntent
                                                            )
                                                                listOf(
                                                                    ServiceTier(
                                                                        id = "priority",
                                                                        name = "Priority",
                                                                    )
                                                                )
                                                            else emptyList(),
                                                    ),
                                                    CodingAgentModel(
                                                        model = "gpt-6-luna",
                                                        displayName = "GPT-6 Luna",
                                                        defaultReasoningEffort = "low",
                                                        supportedReasoningEfforts =
                                                            listOf(
                                                                ReasoningOption(
                                                                    reasoningEffort = "low"
                                                                ),
                                                                ReasoningOption(
                                                                    reasoningEffort = "high"
                                                                ),
                                                            ),
                                                        serviceTiers = emptyList(),
                                                    ),
                                                ),
                                            checkedAt = now,
                                        )
                                    )
                                "/api/installations/fixture/api/opencode/models" ->
                                    wireJson.encodeToString(
                                        ModelCatalog(
                                            connected = true,
                                            models =
                                                listOf(
                                                    CodingAgentModel(
                                                        model = "auto/sonnet",
                                                        displayName = "Sonnet",
                                                        isDefault = true,
                                                        supportedReasoningEfforts =
                                                            listOf(
                                                                ReasoningOption(
                                                                    reasoningEffort = "medium"
                                                                ),
                                                                ReasoningOption(
                                                                    reasoningEffort = "high"
                                                                ),
                                                            ),
                                                        routes =
                                                            listOf(
                                                                ModelRoute(
                                                                    model =
                                                                        "opencode/ling-3.1-flash-free",
                                                                    provider = "opencode",
                                                                    providerName = "OpenCode Zen",
                                                                    billing = "credits",
                                                                    supportedReasoningEfforts =
                                                                        listOf(
                                                                            ReasoningOption(
                                                                                reasoningEffort =
                                                                                    "medium"
                                                                            ),
                                                                            ReasoningOption(
                                                                                reasoningEffort =
                                                                                    "high"
                                                                            ),
                                                                        ),
                                                                ),
                                                                ModelRoute(
                                                                    model =
                                                                        "opencode-go/ling-3.1-flash-free",
                                                                    provider = "opencode-go",
                                                                    providerName = "OpenCode Go",
                                                                    billing = "subscription",
                                                                    supportedReasoningEfforts =
                                                                        listOf(
                                                                            ReasoningOption(
                                                                                reasoningEffort =
                                                                                    "medium"
                                                                            ),
                                                                            ReasoningOption(
                                                                                reasoningEffort =
                                                                                    "high"
                                                                            ),
                                                                        ),
                                                                ),
                                                            ),
                                                    )
                                                ),
                                            checkedAt = now,
                                        )
                                    )
                                "/api/installations/fixture/api/chats/6cc6efab-10af-54c7-a91b-dcff664166a1/resume" ->
                                    wireJson.encodeToString(
                                        chat.execution!!.copy(
                                            status = "queued",
                                            resumeAvailable = false,
                                        )
                                    )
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
                        return MockResponse()
                            .setHeader("Content-Type", "application/json")
                            .setBody(body)
                    }
                }
            server.start()
            FixtureUi(compose).use { ui ->
                val vm =
                    CairnViewModel(
                        ApplicationProvider.getApplicationContext<Application>(),
                        BackgroundWaitVault(),
                        beaconOrigin = "",
                    )
                ui.setContent(vm) {
                    val state by vm.state.collectAsStateWithLifecycle()
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready && !it.busy }
                        vm.connect(server.url("/").toString())
                    }
                    CairnTheme(preference = if (quota) "dark" else "system") {
                        if (state.session.authenticated)
                            Surface(
                                Modifier.fillMaxSize(),
                                color = MaterialTheme.colorScheme.background,
                            ) {
                                Box(Modifier.safeDrawingPadding()) {
                                    ChatScreen(
                                        vm,
                                        if (readOnly) state.copy(usableAgents = emptyList())
                                        else state,
                                        "6cc6efab-10af-54c7-a91b-dcff664166a1",
                                        openChat = {},
                                        back = {},
                                    )
                                }
                            }
                    }
                }
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithText("Conversation de test")
                        .fetchSemanticsNodes()
                        .isNotEmpty() &&
                        (status != "running" ||
                            quota ||
                            compose
                                .onAllNodesWithTag("agent-waiting")
                                .fetchSemanticsNodes()
                                .isNotEmpty())
                }
                check(server, vm)
            }
        }
    }
}

private const val SPEND_LIMIT =
    "You've hit your individual spend limit · run /usage-credits to ask your admin for a higher limit · your weekly limit resets 3pm (UTC)"

private fun quotaEvents(now: Long): List<ChatEvent> {
    fun event(
        id: Long,
        type: String,
        text: String = "",
        payload: Map<String, JsonElement>? = null,
    ) =
        ChatEvent(
            id = id,
            createdAt = now - 30_000 + id * 1000,
            type = type,
            text = text,
            payload = (payload)?.let { kotlinx.serialization.json.JsonObject(it) },
            chatId = SAVED_CHAT_ID,
        )
    fun message(id: Long, text: String) =
        event(
            id,
            "item.completed",
            payload =
                mapOf(
                    "item" to
                        buildJsonObject {
                            put("id", "message-$id")
                            put("type", "agent_message")
                            put("text", text)
                        }
                ),
        )
    return listOf(
        event(
            1,
            "chat.user",
            "Corrige le dialogue de révocation.",
            mapOf("text" to JsonPrimitive("Corrige le dialogue de révocation.")),
        ),
        event(2, "turn.started"),
        message(
            3,
            "Le paramètre details est placé avant action. Les modifications sont conservées ; je poursuis les vérifications.",
        ),
        message(4, SPEND_LIMIT),
        event(
            5,
            "turn.failed",
            payload = mapOf("error" to buildJsonObject { put("message", SPEND_LIMIT) }),
        ),
        event(6, "status", "failed"),
    )
}

/**
 * The server's usage-limit bookkeeping for [quotaEvents]: the reply repeating the limit is an echo,
 * the turn failure and final status stay in the run log, and the failure stays current until the
 * turn or execution moves on. The Rust reducer tests qualify these decisions.
 */
private fun quotaCards(batch: LiveBatch): LiveBatch {
    val movedOn = batch.events.any { it.type == "turn.completed" || it.text == "succeeded" }
    return batch.copy(
        entries =
            batch.entries.map { change ->
                val card = (change as build.cairn.contracts.TimelineChange.A).entry
                val content =
                    when (val content = card.content) {
                        is build.cairn.contracts.TimelineContent.B ->
                            if (content.text == SPEND_LIMIT) content.copy(echo = true) else content
                        is build.cairn.contracts.TimelineContent.C ->
                            content.copy(
                                notice =
                                    content.notice.copy(
                                        prominent = false,
                                        quota =
                                            if (card.source == 5L)
                                                build.cairn.contracts.QuotaFailure(
                                                    current = !movedOn,
                                                    message = SPEND_LIMIT,
                                                    resetsAt = null,
                                                )
                                            else null,
                                    )
                            )
                        else -> content
                    }
                build.cairn.contracts.TimelineChange.A(card.copy(content = content))
            }
    )
}

private class BackgroundWaitVault : SessionVault {
    override fun read(origin: String): String? = null

    override fun write(origin: String, cookie: String?) = Unit
}

private const val SAVED_CHAT_ID = "6cc6efab-10af-54c7-a91b-dcff664166a1"
