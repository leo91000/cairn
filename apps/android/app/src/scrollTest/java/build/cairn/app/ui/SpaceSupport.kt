package build.cairn.app.ui

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction

/** Opens Réglages, the last row of Espace, once it is clear of the bottom bar. */
internal fun ComposeTestRule.openSettingsFromSpace() {
    // What the server answers adds sections above the row: it moves until they are there.
    waitUntil(30_000) { onAllNodesWithText("…").fetchSemanticsNodes().isEmpty() }
    // On a short screen, the message about a changed access covers the row while it shows.
    waitUntil(30_000) {
        onAllNodesWithText("Votre accès à cette installation a changé.")
            .fetchSemanticsNodes()
            .isEmpty()
    }
    onNodeWithTag("space").performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, 100_000f) }
    onNodeWithText("Réglages").performClick()
    waitUntil(30_000) { onAllNodesWithTag("settings-home").fetchSemanticsNodes().isNotEmpty() }
}
