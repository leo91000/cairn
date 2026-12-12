package build.cairn.app.ui

import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Deliverable
import build.cairn.contracts.DeleteChatArtifactsInput
import java.util.UUID
import org.junit.Assert.*

fun ComposeContentTestRule.checkArtifactDeletion(vm: CairnViewModel) {
    val chat = UUID.randomUUID().toString()
    val files =
        (1..4).map {
            Deliverable(
                chatId = chat,
                id = UUID.randomUUID().toString(),
                title = "Rapport $it",
                key = "$it",
                version = 2,
            )
        }
    val calls = mutableListOf<DeleteChatArtifactsInput>()
    setContent {
        var items by remember {
            mutableStateOf(files + files[0].copy(id = "old", title = "Ancien", version = 1))
        }
        CairnTheme("light") {
            ArtifactsPanel(vm, items) { input ->
                calls += input
                val keys = files.filter { it.id in input.latestArtifactIds }.map { it.key }
                items = items.filterNot { it.key in keys }
                if (items.isEmpty()) {
                    // Simulate the live update arriving before the cleanup failure.
                    kotlinx.coroutines.delay(100)
                    error("Nettoyage en attente")
                }
            }
        }
    }

    onNodeWithText("Vider les artifacts").performClick()
    onNodeWithText("Annuler").performClick()
    runOnIdle { assertTrue(calls.isEmpty()) }
    onNodeWithText("Sélectionner").performClick()
    onNodeWithText("Rapport 1").performClick()
    onNodeWithText("Supprimer (1)").performClick()
    onNodeWithText("Supprimer définitivement").performClick()
    onNodeWithText("Ancien").assertDoesNotExist()
    onNodeWithText("Sélectionner").performClick()
    onNodeWithText("Rapport 2").performClick()
    onNodeWithText("Rapport 3").performClick()
    onNodeWithText("Supprimer (2)").performClick()
    onNodeWithText("Supprimer définitivement").performClick()
    onNodeWithText("Vider les artifacts").performClick()
    onNodeWithText("Supprimer définitivement").performClick()
    waitUntil(5000) {
        onAllNodesWithText("Nettoyage en attente").fetchSemanticsNodes().isNotEmpty()
    }
    onNodeWithText("Annuler").performClick()
    onNodeWithText("Les fichiers publiés par l’agent apparaîtront ici.").assertExists()
    runOnIdle {
        assertEquals(listOf(1, 2, 1), calls.map { it.latestArtifactIds.size })
        assertEquals(files.map { it.id }, calls.flatMap { it.latestArtifactIds })
        assertTrue(calls.all { it.chatId == chat })
    }
}
