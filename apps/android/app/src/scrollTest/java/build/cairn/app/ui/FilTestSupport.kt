package build.cairn.app.ui

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule

internal fun ComposeContentTestRule.openRecentFilSection() {
    val tag = "fil-section-recent"
    waitUntil(30_000) { onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty() }
    val recent = onNodeWithTag(tag)
    if (recent.fetchSemanticsNode().config.contains(SemanticsActions.Expand)) recent.performClick()
}
