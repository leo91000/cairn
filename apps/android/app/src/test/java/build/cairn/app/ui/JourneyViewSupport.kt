package build.cairn.app.ui

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.ComposeTestRule

internal fun ComposeTestRule.waitForJourneyText(text: String) {
    waitUntil(10_000) { onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }
}

/** Applies a change and shows its first three frames with the test clock paused. */
internal fun ComposeTestRule.advanceFirstFrames() {
    waitForIdle()
    repeat(3) { mainClock.advanceTimeByFrame() }
}
