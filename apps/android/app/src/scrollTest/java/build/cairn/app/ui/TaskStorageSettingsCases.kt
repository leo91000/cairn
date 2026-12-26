package build.cairn.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.contracts.BuildCacheSettings
import build.cairn.contracts.TaskStorageLimits
import java.util.concurrent.CopyOnWriteArrayList
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

abstract class TaskStorageSettingsCases {
    @get:Rule val compose = createComposeRule()
    private val field = "Disque maximal par tâche (Gio)"
    private val button = "Enregistrer la limite"

    @Test
    fun cacheSupportsR2AndKeepsTheRevision() {
        val saves = CopyOnWriteArrayList<BuildCacheSettings>()
        val original =
            BuildCacheSettings(
                "",
                false,
                "",
                100,
                publish = false,
                region = "",
                revision = "revision",
            )
        compose.setContent {
            MaterialTheme {
                Page {
                    BuildCachePanel(
                        load = { original },
                        save = {
                            saves += it
                            it.copy(revision = "next")
                        },
                    )
                }
            }
        }
        compose
            .onNodeWithText("Cible locale par machine (Gio)")
            .performScrollTo()
            .assertTextContains("100")
        compose
            .onNodeWithContentDescription("Partager les compilations Rust")
            .performScrollTo()
            .performClick()
        compose
            .onNodeWithText("Bucket S3 (facultatif)")
            .performScrollTo()
            .performTextReplacement("cairn-test")
        val endpoint = "https://example.r2.cloudflarestorage.com"
        compose.onNodeWithText("Adresse S3").performScrollTo().performTextReplacement(endpoint)
        compose.onNodeWithText("Région S3").performScrollTo().assertTextContains("auto")
        compose.onNodeWithText("Enregistrer le cache").performScrollTo().performClick()
        compose.waitUntil { saves.size == 1 }
        assertEquals(
            original.copy(
                enabled = true,
                bucket = "cairn-test",
                endpoint = endpoint,
                region = "auto",
            ),
            saves.single(),
        )
        compose.onNodeWithText("Enregistrer le cache").assertIsNotEnabled()
        compose.onNodeWithText("Retirer le cache distant").performScrollTo().performClick()
        compose
            .onNodeWithText("Serveur mbx-cache privé (facultatif)")
            .performScrollTo()
            .performTextReplacement("https://cache.internal")
        for (label in
            listOf(
                "Inclure les tâches natives protégées",
                "Inclure les machines virtuelles",
                "Publier dans le cache distant",
            )) {
            compose.onNodeWithContentDescription(label).performScrollTo().performClick()
        }
        compose.onNodeWithText("Enregistrer le cache").performScrollTo().performClick()
        compose.waitUntil { saves.size == 2 }
        assertEquals(
            original.copy(
                enabled = true,
                revision = "next",
                serverUrl = "https://cache.internal",
                protectedNative = true,
                virtualMachines = true,
                publish = true,
            ),
            saves.last(),
        )
    }

    @Test
    fun customInstallationLimitLoadsAndSavesWithItsRevision() {
        val saves = CopyOnWriteArrayList<TaskStorageLimits>()
        compose.setContent {
            MaterialTheme {
                Page {
                    TaskStorageSettings(
                        load = { TaskStorageLimits(75, "revision-1") },
                        save = {
                            saves += it
                            it.copy(revision = "revision-2")
                        },
                    )
                }
            }
        }
        compose.onNodeWithText(field).performScrollTo().assertTextContains("75")
        compose.onNodeWithText(button).assertIsNotEnabled()
        compose.onNodeWithText(field).performTextReplacement("150")
        compose.onNodeWithText(button).performScrollTo().performClick()
        compose.waitUntil { saves.size == 1 }
        assertEquals(TaskStorageLimits(150, "revision-1"), saves.single())
        compose.onNodeWithText("Limite enregistrée").assertExists()
        compose.onNodeWithText(button).assertIsNotEnabled()
        compose.onNodeWithText("4 ou 8 Gio", substring = true).assertDoesNotExist()
        compose
            .onNodeWithContentDescription(helpLabel("Stockage par tâche"))
            .performScrollTo()
            .performClick()
        compose.onNodeWithText("4 ou 8 Gio", substring = true).assertExists()
    }

    @Test
    fun invalidValuesStayEditableAndCannotBeSaved() {
        compose.setContent {
            MaterialTheme {
                Page {
                    TaskStorageSettings(load = { TaskStorageLimits(150, "current") }, save = { it })
                }
            }
        }
        for (invalid in listOf("31", "1025", "1.5", "")) {
            compose.onNodeWithText(field).performScrollTo().performTextReplacement(invalid)
            compose.onNodeWithText(button).assertIsNotEnabled()
        }
        compose.onNodeWithText(field).performTextReplacement("200")
        compose.onNodeWithText(button).assertIsEnabled()
    }

    @Test
    fun conflictKeepsTheDraftUntilExplicitReload() {
        var loads = 0
        compose.setContent {
            MaterialTheme {
                Page {
                    TaskStorageSettings(
                        load = {
                            loads++
                            TaskStorageLimits(if (loads == 1) 150 else 100, "revision-$loads")
                        },
                        save = { error("Limite modifiée ailleurs") },
                    )
                }
            }
        }
        compose.onNodeWithText(field).performScrollTo().performTextReplacement("200")
        compose.onNodeWithText(button).performScrollTo().performClick()
        compose.onNodeWithText("Limite modifiée ailleurs").assertExists()
        compose.onNodeWithText(field).performScrollTo().assertTextContains("200")
        compose.onNodeWithText("Recharger la limite enregistrée").performScrollTo().performClick()
        compose.onNodeWithText(field).performScrollTo().assertTextContains("100")
        compose.onNodeWithText(button).assertIsNotEnabled()
    }

    @Test
    fun failedInitialLoadCanBeRetried() {
        var loads = 0
        compose.setContent {
            MaterialTheme {
                Page {
                    TaskStorageSettings(
                        load = {
                            loads++
                            if (loads == 1) error("Chargement impossible")
                            TaskStorageLimits(150, "current")
                        },
                        save = { it },
                    )
                }
            }
        }
        compose.onNodeWithText("Chargement impossible").assertExists()
        compose.onNodeWithText("Recharger la limite enregistrée").performScrollTo().performClick()
        compose.onNodeWithText(field).performScrollTo().assertTextContains("150")
    }
}
