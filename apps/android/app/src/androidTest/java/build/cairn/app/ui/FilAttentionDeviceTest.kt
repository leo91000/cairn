package build.cairn.app.ui

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.test.ext.junit.runners.AndroidJUnit4
import build.cairn.app.data.Chat
import build.cairn.contracts.ChatRequester
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class FilAttentionDeviceTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun grandchildKeepsItsDepthWhenItsRequesterHasFinished() {
        val root = Chat(id = "root", title = "Livraison", status = "running")
        val child =
            Chat(
                id = "child",
                title = "Revue",
                status = "succeeded",
                requester = ChatRequester(chatId = root.id, title = root.title),
            )
        val leaf =
            Chat(
                id = "leaf",
                title = "Tests",
                status = "running",
                requester = ChatRequester(chatId = child.id, title = child.title),
            )
        val feed = buildFeed(listOf(root, child, leaf))
        val depths = threadFeed(feed.all).associate { it.item.key to it.depth }
        val row = threadFeed(feed.running, depths).single { it.item.chatId == leaf.id }
        compose.setContent {
            CairnTheme {
                FeedRow(
                    item = row.item,
                    nested = row.nested,
                    depth = row.depth,
                    now = 0,
                    onClick = {},
                )
            }
        }
        compose
            .onNodeWithText("↳ Niveau 2 · Délégué par Revue", useUnmergedTree = true)
            .assertIsDisplayed()
    }

    @Test fun navigationBadge() = FilAttentionCases(compose).navigationBadge()

    @Test
    fun avatarLoaderAnimatesOnlyWhileWorking() =
        FilAttentionCases(compose).avatarLoaderAnimatesOnlyWhileWorking()

    @Test fun conversationActions() = FilAttentionCases(compose).conversationActions()

    @Test fun dockFieldFoldsAway() = FilAttentionCases(compose).dockFieldFoldsAway()
}
