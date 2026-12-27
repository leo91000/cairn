package build.cairn.app.ui

import android.app.Application
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.app.initializeSynchronousWorkManager
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** A reader at the latest output resumes on the recent window, with paging from its boundary. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RecentWindowResumeTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun `a recent window replaces the history and older pages load from its boundary`() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        initializeSynchronousWorkManager(app)
        try {
            MockWebServer().use { server ->
                val revision = "v2:fixture:1"
                val streams = CopyOnWriteArrayList<String>()
                val olderRequests = CopyOnWriteArrayList<String>()
                val state =
                    LiveState(
                        chat =
                            Chat(id = "aa61a476-87e5-5034-b813-8a63564107d7", title = "Diagnostic")
                    )
                fun message(n: Int) =
                    ChatEvent(
                        id = n.toLong(),
                        createdAt = n.toLong(),
                        type = "chat.user",
                        text = "Message %03d".format(n),
                        chatId = "fixture",
                    )
                fun stream(cursor: Int, batch: LiveBatch): MockResponse {
                    val frame =
                        "event: batch\nid: $cursor\ndata: ${wireJson.encodeToString(batch)}\n\n"
                    // Deliver the batch, then hold the connection open.
                    return MockResponse()
                        .setHeader("Content-Type", "text/event-stream")
                        .setBody(frame + ": waiting\n\n".repeat(1000))
                        .throttleBody(frame.toByteArray().size.toLong(), 1, TimeUnit.DAYS)
                }
                server.dispatcher =
                    object : Dispatcher() {
                        override fun dispatch(request: RecordedRequest): MockResponse {
                            val url = request.requestUrl!!
                            if (url.encodedPath == "/api/installations/fixture/api/chats/stream")
                                return MockResponse()
                                    .setHeader("Content-Type", "text/event-stream")
                                    .setBody(": keepalive\n\n".repeat(10000))
                                    .throttleBody(13, 1, TimeUnit.SECONDS)
                            if (
                                url.encodedPath ==
                                    "/api/installations/fixture/api/chats/aa61a476-87e5-5034-b813-8a63564107d7/stream"
                            ) {
                                streams.add(request.path!!)
                                return when (streams.size) {
                                    1 ->
                                        stream(
                                            60,
                                            timelineBatch(
                                                (41..60).map(::message),
                                                state,
                                                false,
                                                false,
                                                revision,
                                                oldest = 41,
                                                hasOlder = true,
                                            ),
                                        )
                                    // The installation answers a long backlog with its recent
                                    // window.
                                    2 ->
                                        stream(
                                            200,
                                            timelineBatch(
                                                (181..200).map(::message),
                                                state,
                                                true,
                                                false,
                                                revision,
                                                oldest = 181,
                                                hasOlder = true,
                                            ),
                                        )
                                    else -> MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE)
                                }
                            }
                            if (
                                url.encodedPath.endsWith(
                                    "/chats/aa61a476-87e5-5034-b813-8a63564107d7/history"
                                )
                            ) {
                                val before = url.queryParameter("before").orEmpty()
                                olderRequests.add(before)
                                val end = before.toInt() - 1
                                return MockResponse()
                                    .setHeader("Content-Type", "application/json")
                                    .setBody(
                                        wireJson.encodeToString(
                                            timelinePage(
                                                events = (end - 19..end).map(::message),
                                                history = revision,
                                                oldest = end - 19L,
                                                hasOlder = false,
                                            )
                                        )
                                    )
                            }

                            return historyFallbackResponse(request.path?.substringBefore('?'))
                        }
                    }
                server.start()
                val fixture = ScrollResumeFixture(compose, app, server)

                fun rows() =
                    compose
                        .onNodeWithTag("conversation-history")
                        .fetchSemanticsNode()
                        .config[SemanticsProperties.CollectionInfo]
                        .rowCount
                try {
                    // The short history prefetches its older page as soon as it is shown.
                    compose.waitUntil(20000) {
                        compose.waitForIdle()
                        olderRequests.size == 1 &&
                            compose
                                .onAllNodesWithTag("conversation-history")
                                .fetchSemanticsNodes()
                                .isNotEmpty() &&
                            rows() == 40
                    }
                    compose.onNodeWithText("Message 060").assertIsDisplayed()

                    // Returning while following asks for the recent window.
                    compose.runOnIdle { fixture.lifecycle.currentState = Lifecycle.State.CREATED }
                    compose.waitUntil(5000) { fixture.vm.api.streamCalls.isEmpty() }
                    compose.runOnIdle { fixture.lifecycle.currentState = Lifecycle.State.RESUMED }
                    compose.waitUntil(10000) {
                        compose.waitForIdle()
                        olderRequests.size == 2
                    }
                    assertEquals(
                        "/api/installations/fixture/api/chats/aa61a476-87e5-5034-b813-8a63564107d7/stream?after=60&history=v2%3Afixture%3A1&window=1&recent=1",
                        streams[1],
                    )
                    // Pages loaded above the replaced events are dropped: paging resumes at
                    // the new boundary, never leaving a silent gap before message 181.
                    assertEquals(listOf("41", "181"), olderRequests.toList())
                    compose.waitUntil(10000) {
                        compose.waitForIdle()
                        rows() == 40
                    }
                    compose.onNodeWithText("Message 200").assertIsDisplayed()
                    compose
                        .onNode(hasScrollAction() and hasTestTag("conversation-history"))
                        .performScrollToNode(hasText("Message 161"))
                    compose.onNodeWithText("Message 161").assertIsDisplayed()
                    assertTrue(
                        compose.onAllNodesWithText("Message 040").fetchSemanticsNodes().isEmpty()
                    )
                } finally {
                    compose.runOnIdle {
                        fixture.lifecycle.currentState = Lifecycle.State.DESTROYED
                        fixture.opened = false
                    }
                    compose.waitForIdle()
                    fixture.vm.api.closeStreams()
                }
            }
        } finally {
            androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
        }
    }
}
