package build.cairn.app.ui

import androidx.compose.ui.test.junit4.v2.createComposeRule
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class MarkdownTablesTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun growingTableKeepsItsMeasuredRows() =
        MarkdownTableCases(compose).growingTableKeepsItsMeasuredRows()

    @Test fun quotedColumns() = MarkdownTableCases(compose).readableColumns("quote")

    @Test fun listedColumns() = MarkdownTableCases(compose).readableColumns("list")

    @Test fun readableColumns() = MarkdownTableCases(compose).readableColumns()
}
