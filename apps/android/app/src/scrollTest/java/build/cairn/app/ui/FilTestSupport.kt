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

/** A destination of the dock at the bottom of the conversation's own list. */
internal fun ComposeContentTestRule.openDrawerTab(name: String) =
    onNode(
            hasContentDescription(name) and
                isSelectable() and
                hasAnyAncestor(hasTestTag("conversation-list-drawer"))
        )
        .performClick()

internal fun ComposeContentTestRule.closeDrawer(tag: String) {
    onNodeWithTag(tag).performSemanticsAction(SemanticsActions.Dismiss)
    waitUntil(10_000) { onAllNodesWithTag(tag).fetchSemanticsNodes().isEmpty() }
}

/** A tab of the conversation panel: "Résumé", "Fichiers" or "Messages". */
internal fun ComposeContentTestRule.openPanelTab(name: String) =
    onNode(
            hasText(name, substring = true) and
                isSelectable() and
                hasAnyAncestor(hasTestTag("conversation-tools-drawer"))
        )
        .performClick()

/** Shows one of the agent page's tabs: « Activité », « Accès » or « Réglages ». */
internal fun ComposeContentTestRule.openAgentTab(name: String) {
    // From the top: scrolled first, the tabs would sit under the header, which takes the press.
    onNodeWithTag("agent-overview").performScrollToKey("agent")
    onNode(hasText(name) and isSelectable() and hasAnyAncestor(hasTestTag("agent-page")))
        .performClick()
    waitForIdle()
}
