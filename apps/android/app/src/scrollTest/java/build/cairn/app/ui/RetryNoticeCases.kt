package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

/** The actual conversation/run notices tick from one immutable run, with no server or stream. */
abstract class RetryNoticeCases {
    @get:Rule val compose = createComposeRule()

    protected open fun capture(name: String) {}

    private fun execution(deadline: Long) =
        ConversationExecution(
            chatId = "retry",
            status = "queued",
            accountWaitReason = "Temporary agent error. Retrying in 30 seconds (attempt 1/3).",
            retry =
                RunRetry(
                    attempt = 1,
                    limit = 5,
                    nextAttemptAt = deadline,
                    cause =
                        RunRetryCause(
                            kind = "timeout",
                            message = "Temporary timeout",
                        ),
                ),
        )

    /** Like CairnApp, the background surface gives the text its theme colours. */
    @Composable
    private fun Notices(execution: ConversationExecution) {
        CairnTheme {
            Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                Column(Modifier.safeDrawingPadding()) {
                    ChatRunWaitingNotice(execution, {})
                }
            }
        }
    }

    @Test
    fun conversationAndRunCountDownWithoutNewEvents() {
        compose.setContent {
            val current = remember { execution(System.currentTimeMillis() + 4000) }
            Notices(current)
        }
        val countdown = (1..4).map { hasText("${it}s") }.reduce { left, right -> left or right }
        compose.onAllNodes(countdown).assertCountEquals(1)
        compose.onNodeWithText("Bientôt").assertDoesNotExist()
        compose.onAllNodesWithTag("recovery-notice").assertCountEquals(1)
        compose.onAllNodesWithText("Reprise 1/5").assertCountEquals(1)
        capture("countdown")
        compose.waitUntil(6000) {
            compose.onAllNodesWithText("Bientôt").fetchSemanticsNodes().size == 1
        }
        capture("now")
    }

    @Test
    fun noticesFollowRunUpdatesAndKeepOtherWaitReasons() {
        val current = mutableStateOf(execution(System.currentTimeMillis() + 60_000))
        compose.setContent { Notices(current.value) }
        compose.onAllNodesWithText("Reprise 1/5", substring = true).assertCountEquals(1)
        compose.runOnIdle {
            current.value =
                current.value.copy(
                    retry =
                        current.value.retry!!.copy(
                            attempt = 2,
                            nextAttemptAt = System.currentTimeMillis() + 120_000,
                        )
                )
        }
        compose.onAllNodesWithText("Reprise 2/5", substring = true).assertCountEquals(1)
        capture("attempt")
        compose.runOnIdle {
            current.value = current.value.copy(accountWaitReason = "Waiting for capacity.")
        }
        compose.onAllNodesWithText("Waiting for capacity.", substring = true).assertCountEquals(1)
        compose.onAllNodesWithTag("recovery-notice").assertCountEquals(0)
        capture("priority")

        compose.runOnIdle {
            current.value = current.value.copy(accountWaitReason = null, status = "running")
        }
        compose.onAllNodesWithTag("recovery-notice").assertCountEquals(0)
        compose.onAllNodesWithText("Conversation en attente").assertCountEquals(0)
    }

    @Test
    fun retryCanBeCancelledAndBusyDisablesTheActionOnANarrowScreen() {
        var cancelled = 0
        val busy = mutableStateOf(false)
        compose.setContent {
            val current = remember { execution(System.currentTimeMillis() + 80_000) }
            CairnTheme {
                CompositionLocalProvider(
                    LocalDensity provides Density(LocalDensity.current.density, 1.5f)
                ) {
                    Surface(Modifier.width(320.dp).safeDrawingPadding()) {
                        ChatRunWaitingNotice(
                            current,
                            {},
                            busy = busy.value,
                            cancelRetry = { cancelled++ },
                        )
                    }
                }
            }
        }
        val titleLayouts = mutableListOf<TextLayoutResult>()
        compose.onNodeWithText("Nouvelle tentative automatique").performSemanticsAction(
            SemanticsActions.GetTextLayoutResult
        ) {
            it(titleLayouts)
        }
        assertTrue(
            "Large text must remain readable on a narrow screen",
            titleLayouts.single().lineCount <= 3,
        )
        compose.onNodeWithText("Annuler la reprise").assertIsDisplayed().performClick()
        assertEquals(1, cancelled)
        compose.onNodeWithText("Voir le détail").performClick()
        compose.onNodeWithText("Temporary timeout").assertIsDisplayed()
        capture("narrow-details")
        compose.runOnIdle { busy.value = true }
        compose.onNodeWithText("Annuler la reprise").assertIsNotEnabled()
    }

    @Test
    fun chatShowsOneRetryNoticePerFailureChainWithItsRetryTitle() {
        fun failure(
            position: Long,
            message: String,
            retry: build.cairn.contracts.TimelineRetry? = null,
            retried: Long? = null,
            prominent: Boolean = true,
        ) =
            noticeCard(
                position,
                TimelineNotice(
                    code = "failure",
                    detail = message,
                    origin = "turn",
                    prominent = prominent,
                    retried = retried,
                    retry = retry,
                    state = if (retry != null) "info" else "error",
                ),
            )
        val capacity = "Selected model is at capacity. Please try a different model."
        val connection = "WebSocket connection failed: 503 Service Unavailable"
        val retry = build.cairn.contracts.TimelineRetry(attempt = 1, limit = 3)
        // The server's cards: the failure announces Cairn's retry.
        var cards by mutableStateOf(listOf(failure(2, capacity, retry)))
        compose.setContent {
            CairnTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    Column(Modifier.safeDrawingPadding()) { ConversationNotices(cards) }
                }
            }
        }
        compose
            .onNodeWithText("Erreur temporaire — nouvelle tentative automatique 1/3")
            .assertIsDisplayed()
        compose.onAllNodesWithText(capacity).assertCountEquals(1)
        capture("failure-retrying")

        // The retried attempt failed the same way: its card replaces the first one.
        cards =
            listOf(
                failure(2, capacity, retry, prominent = false),
                failure(5, capacity, retried = 1),
            )
        compose
            .onNodeWithText("L’agent a rencontré une erreur après 1 nouvelle tentative automatique")
            .assertIsDisplayed()
        compose.onAllNodesWithText(capacity).assertCountEquals(1)

        // A retry title says more than the connection pattern of its reason.
        cards = listOf(failure(2, connection, retry))
        compose
            .onNodeWithText("Erreur temporaire — nouvelle tentative automatique 1/3")
            .assertIsDisplayed()
        compose.onNodeWithText("Connexion interrompue").assertDoesNotExist()
    }
}
