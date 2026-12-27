package build.cairn.app.ui

import android.view.View
import android.view.ViewGroup
import android.view.inspector.WindowInspector
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.onRoot
import java.io.File

internal fun markdownTextViews(): List<MarkdownTextView> {
    fun collect(view: View): List<MarkdownTextView> =
        when (view) {
            is MarkdownTextView -> listOf(view)
            is ViewGroup -> (0 until view.childCount).flatMap { collect(view.getChildAt(it)) }
            else -> emptyList()
        }

    return WindowInspector.getGlobalWindowViews().flatMap(::collect)
}

internal fun ComposeTestRule.screenshot(
    name: String,
    settle: Boolean = false,
    target: ComposeTestRule.() -> SemanticsNodeInteraction = { onRoot() },
) {
    val directory = System.getProperty("cairn.screenshots.dir") ?: return
    if (settle) waitForIdle()
    File(directory).mkdirs()
    target().capturePng(File(directory, "$name.png"))
}
