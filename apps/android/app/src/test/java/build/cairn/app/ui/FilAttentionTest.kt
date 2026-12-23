package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import build.cairn.app.data.Chat
import build.cairn.contracts.ChatRequester
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class FilAttentionTest {
    @get:Rule val compose = createComposeRule()

    @Test fun navigationBadge() = FilAttentionCases(compose).navigationBadge()

    @Test
    fun avatarLoaderAnimatesOnlyWhileWorking() =
        FilAttentionCases(compose).avatarLoaderAnimatesOnlyWhileWorking()

    @Test fun conversationActions() = FilAttentionCases(compose).conversationActions()

    @Test fun dockFieldFoldsAway() = FilAttentionCases(compose).dockFieldFoldsAway()

    @Test
    fun nestedDelegatedRowAnnouncesRequester() {
        val requester = Chat(id = "parent", title = "Travail en cours", status = "running")
        val delegated =
            Chat(
                id = "child",
                title = "Vérification déléguée",
                status = "running",
                requester = ChatRequester(chatId = requester.id, title = requester.title),
            )
        val section = buildFeed(listOf(requester, delegated)).sections.single()
        compose.setContent {
            CairnTheme {
                Column {
                    for ((item, nested) in threadFeed(section.items)) {
                        FeedRow(item = item, nested = nested, now = 0, onClick = {})
                    }
                }
            }
        }

        compose
            .onNodeWithTag("fil-nested")
            .assertIsDisplayed()
            .assert(hasText("Vérification déléguée"))
            .assert(
                SemanticsMatcher.expectValue(
                    SemanticsProperties.StateDescription,
                    "Délégué par Travail en cours",
                )
            )
        compose.onNodeWithTag("fil-requester", useUnmergedTree = true).assertDoesNotExist()
    }
}
