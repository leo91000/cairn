package build.cairn.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.contracts.ConversationRetention
import build.cairn.contracts.SetConversationRetentionInput
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

abstract class ConversationRetentionCases {
    @get:Rule val compose = createComposeRule()

    @Test
    fun expiredEnvironmentExplainsWhatSurvivesOnlyUntilResumption() {
        val expiration =
            androidx.compose.runtime.mutableStateOf(EnvironmentExpiration(1, current = true))
        compose.setContent {
            MaterialTheme { EnvironmentExpirationRow(expiration.value) }
        }
        val divider = compose.onNodeWithTag("environment-expiration", useUnmergedTree = true)
        divider.assertContentDescriptionEquals(
            "Environnement expiré. Reprise au prochain message avec l’historique. Modifications non poussées perdues."
        )

        compose.runOnIdle { expiration.value = EnvironmentExpiration(1, current = false) }
        divider.assertContentDescriptionEquals("Environnement expiré")
    }

    @Test
    fun interruptedCleanupStillReportsTheRetry() {
        compose.setContent {
            MaterialTheme { EnvironmentCleanupError("Node indisponible") }
        }
        compose.onNodeWithText("Le nettoyage réessaiera : Node indisponible").assertExists()
    }

    @Test
    fun retentionLoadsConfirmsTheDelayAndNativeReserveAndCanBeDisabled() {
        val saves = CopyOnWriteArrayList<SetConversationRetentionInput>()
        compose.setContent {
            MaterialTheme {
                Page {
                    ConversationRetentionSettings(
                        load = { ConversationRetention(7, 0) },
                        save = {
                            saves += it
                            ConversationRetention(it.inactivityDays, it.nativeReserveGiB ?: 0)
                        },
                    )
                }
            }
        }
        compose.onNodeWithText("Jours d’inactivité").performScrollTo().assertTextContains("7")
        compose.onNodeWithText("Jours d’inactivité").performTextReplacement("14")
        val reserve = compose.onNodeWithText("Espace libre visé par machine native (Gio)")
        val save = compose.onNodeWithText("Enregistrer les réglages")
        reserve.performScrollTo().assertTextContains("0")
        reserve.performTextReplacement("65536")
        save.performScrollTo().assertIsNotEnabled()
        reserve.performScrollTo().performTextReplacement("97")
        save.performScrollTo().performClick()
        compose.onNodeWithText("Enregistrer les réglages ?").assertExists()
        compose
            .onNodeWithText(
                "L’historique, les pièces jointes et les livrables sont conservés",
                substring = true,
            )
            .assertExists()
        compose.onNodeWithText("97 Gio disponibles", substring = true).assertExists()
        assertEquals(emptyList<SetConversationRetentionInput>(), saves.toList())
        compose.onNodeWithText("Annuler").performClick()
        assertEquals(emptyList<SetConversationRetentionInput>(), saves.toList())
        save.performClick()
        compose.onNodeWithText("Confirmer").performClick()
        compose.waitUntil { saves.size == 1 }
        assertEquals(listOf(SetConversationRetentionInput(14, 97)), saves.toList())
        compose.onNodeWithText("Réglages enregistrés").assertExists()
        compose.onNodeWithText("Jours d’inactivité").performScrollTo().performTextReplacement("-1")
        save.performScrollTo().assertIsNotEnabled()
        compose.onNodeWithText("Jours d’inactivité").performScrollTo().performTextReplacement("0")
        save.performScrollTo().performClick()
        compose.onNodeWithText("Confirmer").performClick()
        compose.waitUntil { saves.size == 2 }
        assertEquals(
            listOf(SetConversationRetentionInput(14, 97), SetConversationRetentionInput(0, 97)),
            saves.toList(),
        )
    }

    @Test
    fun recreationClosesConfirmationWhileTheRetentionPolicyReloads() {
        val restoration = StateRestorationTester(compose)
        val loaded = ConversationRetention(0, 3)
        val reloaded = CompletableDeferred<ConversationRetention>()
        val loads = AtomicInteger()
        val saves = CopyOnWriteArrayList<SetConversationRetentionInput>()
        restoration.setContent {
            MaterialTheme {
                Page {
                    ConversationRetentionSettings(
                        load = { if (loads.getAndIncrement() == 0) loaded else reloaded.await() },
                        save = {
                            saves += it
                            ConversationRetention(it.inactivityDays, it.nativeReserveGiB)
                        },
                    )
                }
            }
        }
        compose.onNodeWithText("Jours d’inactivité").performScrollTo().performTextReplacement("7")
        compose
            .onNodeWithText("Espace libre visé par machine native (Gio)")
            .performScrollTo()
            .performTextReplacement("0")
        compose.onNodeWithText("Enregistrer les réglages").performScrollTo().performClick()
        compose.onNodeWithText("Enregistrer les réglages ?").assertExists()

        restoration.emulateSavedInstanceStateRestore()
        compose.waitUntil { loads.get() == 2 }
        compose.onNodeWithText("Enregistrer les réglages ?").assertDoesNotExist()
        compose.onNodeWithText("Confirmer").assertDoesNotExist()
        assertEquals(emptyList<SetConversationRetentionInput>(), saves.toList())

        reloaded.complete(loaded)
        compose.onNodeWithText("Jours d’inactivité").performScrollTo().assertTextContains("0")
        compose
            .onNodeWithText("Espace libre visé par machine native (Gio)")
            .performScrollTo()
            .assertTextContains("3")
    }

    @Test
    fun anOlderInstallationStillAcceptsInactivityChanges() {
        val saves = CopyOnWriteArrayList<SetConversationRetentionInput>()
        compose.setContent {
            MaterialTheme {
                Page {
                    ConversationRetentionSettings(
                        load = { ConversationRetention(7) },
                        save = {
                            saves += it
                            ConversationRetention(it.inactivityDays)
                        },
                    )
                }
            }
        }
        compose.onNodeWithText("Espace libre visé par machine native (Gio)").assertDoesNotExist()
        compose.onNodeWithText("Jours d’inactivité").performScrollTo().performTextReplacement("5")
        compose.onNodeWithText("Enregistrer les réglages").performScrollTo().performClick()
        compose.onNodeWithText("Confirmer").performClick()
        compose.waitUntil { saves.isNotEmpty() }
        assertEquals(listOf(SetConversationRetentionInput(5)), saves.toList())
    }

    @Test
    fun failedSaveKeepsTheDialogOpenAndAllowsRetry() {
        var attempts = 0
        compose.setContent {
            MaterialTheme {
                Page {
                    ConversationRetentionSettings(
                        load = { ConversationRetention(7, 0) },
                        save = {
                            attempts++
                            if (attempts == 1) error("Enregistrement impossible")
                            ConversationRetention(it.inactivityDays, it.nativeReserveGiB ?: 0)
                        },
                    )
                }
            }
        }
        compose.onNodeWithText("Enregistrer les réglages").performScrollTo().performClick()
        compose.onNodeWithText("Confirmer").performClick()
        compose.onNodeWithText("Enregistrement impossible").assertExists()
        compose.onNodeWithText("Confirmer").performClick()
        compose.onNodeWithText("Réglages enregistrés").assertExists()
    }
}
