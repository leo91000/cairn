package build.cairn.app.ui

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeContentTestRule

internal fun ComposeContentTestRule.openRecentFilSection() {
    val tag = "fil-section-recent"
    waitUntil(30_000) {
        if (onAllNodesWithTag("fil").fetchSemanticsNodes().isEmpty()) return@waitUntil false
        runCatching { onNodeWithTag("fil").performScrollToNode(hasTestTag(tag)) }.isSuccess &&
            onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()
    }
    val recent = onNodeWithTag(tag)
    if (recent.fetchSemanticsNode().config.contains(SemanticsActions.Expand)) recent.performClick()
}
