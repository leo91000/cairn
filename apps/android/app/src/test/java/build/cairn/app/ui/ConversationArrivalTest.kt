package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.*
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** A row joining an open conversation rises into place; the rows it opened with stay still. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ConversationArrivalTest {
    @get:Rule val compose = createComposeRule()

    private class Owner : LifecycleOwner {
        val registry = LifecycleRegistry(this)
        override val lifecycle: Lifecycle
            get() = registry
    }

    private val chatId = "b7c1e2d4-5a6f-4b8c-9d0e-1f2a3b4c5d6e"

    @Test
    fun `a message joining the open conversation rises while the opening rows stay still`() =
        checkArrival(false)

    @Test
    fun `a saved preview reveals its missing reply before live arrivals resume`() =
        checkArrival(true)

    @Test
    fun `a saved preview can catch up while navigation is still entering the chat`() =
        checkArrival(true, entering = true)

    private fun checkArrival(fromCache: Boolean, entering: Boolean = false) {
        val app = ApplicationProvider.getApplicationContext<Application>()
        androidx.work.testing.WorkManagerTestInitHelper.initializeTestWorkManager(
            app,
            androidx.work.Configuration.Builder()
                .setExecutor(androidx.work.testing.SynchronousExecutor())
                .build(),
        )
        try {
            MockWebServer().use { server ->
                val state = LiveState(chat = Chat(id = chatId, title = "Arrivées"))
                val streams = CopyOnWriteArrayList<String>()
                val release = CountDownLatch(1)
                fun message(n: Int) =
                    ChatEvent(
                        id = n.toLong(),
                        createdAt = n.toLong(),
                        type = "chat.user",
                        text = "Message %03d".format(n),
                        chatId = chatId,
                    )
                fun frame(cursor: Int, events: List<ChatEvent>) =
                    "event: batch\nid: $cursor\ndata: ${wireJson.encodeToString(timelineBatch(events, state, false, false, "v2:run:1"))}\n\n"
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
                                    "/api/installations/fixture/api/chats/$chatId/stream"
                            ) {
                                streams.add(request.path!!)
                                return when (streams.size + if (fromCache) 1 else 0) {
                                    // The opening history, after which the stream ends.
                                    1 ->
                                        MockResponse()
                                            .setHeader("Content-Type", "text/event-stream")
                                            .setBody(frame(20, (1..20).map(::message)))
                                    // A reconnect confirms the missed message, then delivers
                                    // a new live message on the same connection.
                                    2 -> {
                                        release.await(30, TimeUnit.SECONDS)
                                        val body = frame(21, listOf(message(21)))
                                        val next = frame(22, listOf(message(22)))
                                        MockResponse()
                                            .setHeader("Content-Type", "text/event-stream")
                                            .setBody(body + next + ": waiting\n\n".repeat(1000))
                                            .throttleBody(
                                                body.toByteArray().size.toLong(),
                                                1,
                                                TimeUnit.SECONDS,
                                            )
                                    }
                                    else -> MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE)
                                }
                            }
                            val body =
                                when (request.path?.substringBefore('?')) {
                                    "/api/installations" -> beaconInstallationsFixture()
                                    "/api/account/session" -> beaconAccountFixture("fixture")
                                    "/api/installations/fixture/api/projects" ->
                                        """{"projects":[]}"""
                                    "/api/installations/fixture/api/agents" -> """{"agents":[]}"""
                                    "/api/installations/fixture/api/skills" -> "[]"
                                    "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
                                    else -> "{}"
                                }
                            return MockResponse()
                                .setHeader("Content-Type", "application/json")
                                .setBody(body)
                        }
                    }
                server.start()
                val vm = CairnViewModel(app, MemoryVault(), beaconOrigin = "")
                val now = AtomicLong(0)
                lateinit var owner: Owner
                var opened by mutableStateOf(false)
                compose.setContent {
                    val workspace by vm.state.collectAsStateWithLifecycle()
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready }
                        vm.connect(server.url("/").toString())
                        if (fromCache) {
                            val api = vm.api
                            vm.historyCache.save(
                                vm.historyCache.key(
                                    api.cacheScope,
                                    api.csrf,
                                    savedChatPath(chatId),
                                ),
                                timelineCache(20, "v2:run:1", state, (1..20).map(::message)),
                            )
                        }
                        opened = true
                    }
                    val testOwner = remember {
                        Owner().also {
                            it.registry.currentState =
                                if (entering) Lifecycle.State.STARTED else Lifecycle.State.RESUMED
                        }
                    }
                    owner = testOwner
                    if (workspace.session.authenticated && opened) {
                        CompositionLocalProvider(
                            LocalLifecycleOwner provides testOwner,
                            LocalArrivalClock provides { now.get() },
                        ) {
                            CairnTheme("dark") {
                                Surface(Modifier.fillMaxSize()) {
                                    ChatScreen(vm, workspace, chatId, openChat = {})
                                }
                            }
                        }
                    }
                }
                fun shown(text: String) =
                    compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty()
                fun top(text: String): Dp = compose.onNodeWithText(text).getBoundsInRoot().top
                fun gap(above: String, below: String): Dp = top(below) - top(above)
                try {
                    compose.waitUntil(20000) {
                        compose.waitForIdle()
                        shown("Message 020")
                    }
                    val openingGap = gap("Message 019", "Message 020")

                    // The conversation has opened; arrivals are held at their start.
                    now.set(10_000)
                    compose.mainClock.autoAdvance = false
                    release.countDown()
                    compose.waitUntil(20000) {
                        compose.mainClock.advanceTimeByFrame()
                        shown("Message 021")
                    }
                    repeat(3) { compose.mainClock.advanceTimeByFrame() }
                    val confirmationGap = gap("Message 020", "Message 021")
                    val rise = if (fromCache) 6.dp else 0.dp
                    assertEquals((openingGap + rise).value, confirmationGap.value, 0.5f)
                    if (entering) {
                        compose.runOnUiThread {
                            owner.registry.currentState = Lifecycle.State.RESUMED
                        }
                        repeat(3) { compose.mainClock.advanceTimeByFrame() }
                        assertEquals(
                            confirmationGap.value,
                            gap("Message 020", "Message 021").value,
                            0.5f,
                        )
                    }
                    now.addAndGet(290)
                    repeat(3) { compose.mainClock.advanceTimeByFrame() }
                    assertEquals(openingGap.value, gap("Message 020", "Message 021").value, 0.5f)
                    now.addAndGet(OPENING_GRACE_MS)
                    compose.waitUntil(20000) {
                        compose.mainClock.advanceTimeByFrame()
                        shown("Message 022")
                    }
                    repeat(3) { compose.mainClock.advanceTimeByFrame() }
                    val arriving = gap("Message 021", "Message 022")
                    assertEquals(openingGap.value, gap("Message 019", "Message 020").value, 0.5f)

                    now.addAndGet(ARRIVAL_MS.toLong())
                    repeat(3) { compose.mainClock.advanceTimeByFrame() }
                    val rested = gap("Message 021", "Message 022")
                    assertTrue(
                        "the new row rises about 10 dp into place: $arriving → $rested",
                        arriving - rested > 8.dp,
                    )
                    assertEquals(openingGap.value, gap("Message 019", "Message 020").value, 0.5f)
                    assertEquals(if (fromCache) 1 else 2, streams.size)
                } finally {
                    compose.mainClock.autoAdvance = true
                    compose.runOnIdle {
                        owner.registry.currentState = Lifecycle.State.DESTROYED
                        opened = false
                    }
                    compose.waitForIdle()
                    vm.api.closeStreams()
                }
            }
        } finally {
            androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
        }
    }
}
