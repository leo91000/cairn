package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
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

    @Test
    fun `an unread conversation that did not succeed says so`() {
        val chats =
            listOf("cancelled" to "Travail annulé", "succeeded" to "Travail terminé").map {
                (status, title) ->
                Chat(
                    id = status,
                    title = title,
                    status = status,
                    unread = true,
                    finishedAt = 5,
                    updatedAt = 5,
                    preview = "Aperçu",
                )
            }
        val items = buildFeed(chats).unread
        compose.setContent {
            CairnTheme { Column { items.forEach { FeedRow(item = it, now = 5, onClick = {}) } } }
        }

        compose.onNodeWithText("Annulée", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Terminée", substring = true).assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "w1000dp-h700dp-mdpi")
    fun `a wide screen deletes a row over its own width`() {
        val item = buildFeed(listOf(Chat(id = "1", title = "À supprimer"))).all.single()
        compose.setContent {
            CairnTheme { Column { FeedRow(item = item, now = 0, onClick = {}, onDelete = {}) } }
        }

        compose
            .onNode(
                SemanticsMatcher("deletes by swipe") { node ->
                    node.config.getOrNull(SemanticsActions.CustomActions).orEmpty().any {
                        it.label == "Supprimer"
                    }
                }
            )
            .assertWidthIsEqualTo(760.dp)
    }

    @Test
    fun `rows name who asks when there is no project`() {
        val question = Chat(id = "1", title = "Un", agentName = "Designer", pendingQuestions = 1)
        val items = buildFeed(listOf(question)).all
        compose.setContent {
            CairnTheme { Column { items.forEach { FeedRow(item = it, now = 5, onClick = {}) } } }
        }

        compose.onNodeWithText("Designer", substring = true).assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "w320dp-h700dp-mdpi")
    fun `large text leaves the title its width`() {
        val title = "Compte à reconnecter"
        val item = buildFeed(listOf(Chat(id = "1", title = title, status = "failed"))).all.single()
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(1f, fontScale = 2f)) {
                CairnTheme { Column { FeedRow(item = item, now = 5, onClick = {}) } }
            }
        }

        compose.onNodeWithText(title, useUnmergedTree = true).assertWidthIsAtLeast(200.dp)
        compose.onNodeWithContentDescription("Voir : $title").assertIsDisplayed()
    }
}
