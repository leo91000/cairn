package build.cairn.app.ui

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteractionsProvider
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction

/** Opens Réglages, the last row of Espace, once it is clear of the bottom bar. */
internal fun SemanticsNodeInteractionsProvider.openSettingsFromSpace() {
    onNodeWithTag("space").performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, 100_000f) }
    onNodeWithText("Réglages").performClick()
}
