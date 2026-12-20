package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.*
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTextInput
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.ApiException
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.ConnectionException
import build.cairn.app.data.MemoryVault
import build.cairn.app.data.ReplyDrafts
import build.cairn.app.data.ReplyWorkspaceBlock
import build.cairn.app.data.ReplyWorkspaceCache
import build.cairn.app.data.ReplyWorkspaceHost
import build.cairn.app.data.ReplyWorkspaceState
import build.cairn.app.data.ReplyWorkspaces
import build.cairn.app.data.replyWorkspaceFailure
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancel
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper

/**
 * Hosts the packaged workspace program with the packaged evaluator as its `interactive` callback.
 * QuickJS has no JVM binary in unit tests, so Node evaluates the exact program the app compiles;
 * `InteractiveReplyDeviceTest` covers the device engine.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class ReplyWorkspaceTest {
    @get:Rule val compose = createComposeRule()
    @get:Rule val folder = TemporaryFolder()

    private val source =
        """{"version":1,"id":"quote","summary":"Quote","nodes":[{"kind":"number","id":"qty","label":"Quantity","value":2,"min":0,"max":10}]}"""
    private val key = ReplyDrafts.Key("chat", "card", "quote")

    private fun block(values: JsonObject = JsonObject(emptyMap()), anchor: String = "") =
        ReplyWorkspaceBlock(
            id = "quote",
            revision = "69b9b8b9",
            source = source,
            values = values,
            scenarios = JsonArray(emptyList()),
            anchor = anchor,
            draft = "Quote\nQuantity: 2",
            valid = true,
        )

    private val saved = buildJsonObject {
        put("blockId", "quote")
        put("revision", 3)
        put("source", source)
        put("values", buildJsonObject { put("qty", 5) })
        put(
            "scenarios",
            buildJsonArray {
                add(
                    buildJsonObject {
                        put("draft", "Quote\nQuantity: 4")
                        put("values", buildJsonObject { put("qty", 4) })
                    }
                )
            },
        )
        put("note", "Check stock")
        put("anchor", "")
        put("pinned", true)
        put("days", 30)
        put("updatedAt", 1_700_000_000_000)
        put("expiresAt", 1_702_592_000_000)
    }

    private val book = buildJsonObject {
        put("actor", "leo")
        put("private", buildJsonArray { add(saved) })
        put("shared", JsonArray(emptyList()))
    }

    // A first visit: nothing saved yet, so no card precedes the private draft.
    private val emptyBook = buildJsonObject {
        put("actor", "leo")
        put("private", JsonArray(emptyList()))
        put("shared", JsonArray(emptyList()))
    }

    private val engine: suspend (JsonObject) -> JsonObject? by lazy {
        val node =
            System.getenv("PATH")
                .orEmpty()
                .split(File.pathSeparator)
                .map { File(it, "node") }
                .firstOrNull { it.canExecute() }
        // A skipped suite never counts as passed: CI and local checks provide Node.
        checkNotNull(node) { "Node evaluates the packaged program on the JVM; install it." }
        // The same assets and the same composition the app compiles in QuickJS.
        val assets = ApplicationProvider.getApplicationContext<Application>().assets
        fun read(name: String) = assets.open(name).bufferedReader().use { it.readText() }
        val program = workspaceProgram(read("workspace.js"), read("reply.js"))
        val script =
            folder.newFile("workspace.cjs").apply {
                writeText(
                    "const readInput = () => require('fs').readFileSync(0, 'utf8');\n" +
                        "process.stdout.write(String($program));\n"
                )
            }
        val evaluate: suspend (JsonObject) -> JsonObject? = { input ->
            evaluations++
            val process = ProcessBuilder(node.path, script.path).start()
            process.outputStream.use { it.write(input.toString().toByteArray()) }
            val output = process.inputStream.bufferedReader().use { it.readText() }
            val error = process.errorStream.bufferedReader().use { it.readText() }
            check(process.waitFor() == 0) { error }
            Json.parseToJsonElement(output).jsonObject
        }
        evaluate
    }
    private var evaluations = 0

    private class Server {
        val calls = mutableListOf<Pair<Boolean, JsonObject>>()
        var answer: suspend (Boolean, JsonObject) -> JsonObject = { _, _ -> JsonObject(emptyMap()) }

        suspend fun call(manage: Boolean, args: JsonObject): JsonObject {
            calls += manage to args
            return answer(manage, args)
        }
    }

    private fun TestScope.host(
        server: Server,
        owner: Boolean = true,
        cache: ReplyWorkspaceCache? = null,
        links: MutableList<String> = mutableListOf(),
    ): ReplyWorkspaceHost {
        var id = 0
        return ReplyWorkspaceHost(
            chat = "chat",
            owner = owner,
            fr = true,
            evaluate = engine,
            call = server::call,
            copyLink = { links += it },
            cache = cache,
            scope = cache?.let { "origin+installation\u0000account" },
            now = { 1_700_000_100_000 },
            uuid = { "00000000-0000-4000-8000-%012d".format(++id) },
            io = StandardTestDispatcher(testScheduler),
        )
    }

    /** Holds the next evaluation of [event] until [gate] completes. */
    private class Hold {
        var event: String? = null
        val gate = CompletableDeferred<Unit>()
    }

    private fun TestScope.holding(server: Server, hold: Hold): ReplyWorkspaceHost {
        val base = host(server)
        return ReplyWorkspaceHost(
            chat = base.chat,
            owner = base.owner,
            fr = base.fr,
            evaluate = { input ->
                if (hold.event != null && input.string("event") == hold.event) {
                    hold.event = null
                    hold.gate.await()
                }
                engine(input)
            },
            call = base.call,
            copyLink = base.copyLink,
            cache = base.cache,
            scope = base.scope,
            now = base.now,
            uuid = base.uuid,
            io = base.io,
        )
    }

    private fun ReplyWorkspaceState.selectedTab() =
        view.single { it.string("style") == "tab" && it.flag("selected") }.string("action")

    private fun ReplyWorkspaceState.actions() = view.mapNotNull {
        (it["action"] as? JsonPrimitive)?.content
    }

    private fun ReplyWorkspaceState.texts() = view.mapNotNull {
        it.takeIf { "action" !in it && "name" !in it }?.string("text")
    }

    // Tasks of the test scheduler that advanceUntilIdle runs, outside the test's own job.
    private fun TestScope.workers() = CoroutineScope(StandardTestDispatcher(testScheduler))

    private fun TestScope.opened(
        server: Server,
        host: ReplyWorkspaceHost,
        restore: (JsonObject, JsonArray) -> Unit = { _, _ -> },
    ): ReplyWorkspaceState {
        server.answer = { _, _ -> book }
        val state = ReplyWorkspaceState(key, "69b9b8b9", workers())
        state.bind(block(), host, restore)
        state.show()
        advanceUntilIdle()
        return state
    }

    /**
     * The reopened block shows its defaults, not the saved view, so saving replaces the view only
     * after the review.
     */
    private fun TestScope.replaceSaved(state: ReplyWorkspaceState) {
        assertTrue(state.act("save"))
        advanceUntilIdle()
        assertEquals("replace", state.model["confirm"]?.jsonPrimitive?.content)
        assertTrue(state.act("confirm"))
    }

    @Test
    fun receivedListRendersTabsAndSavedViewThroughTheEvaluator() = runTest {
        val server = Server()
        val state = opened(server, host(server))

        assertEquals(listOf(false to buildJsonObject { put("op", "list") }), server.calls)
        assertFalse(state.busy)
        val tabs = state.actions().filter { it.startsWith("tab:") }
        assertEquals(
            listOf("tab:private", "tab:discussion", "tab:data", "tab:files", "tab:policy"),
            tabs,
        )
        // The current tab is flagged `selected`; its text no longer carries a "• " prefix.
        val current = state.view.single { it.string("action") == "tab:private" }
        assertEquals("Ma vue", current.string("text"))
        assertEquals("tab", current.string("style"))
        assertTrue(current.flag("selected"))
        assertTrue(
            state.view
                .filter { it.string("style") == "tab" && it !== current }
                .none {
                    it.flag("selected")
                }
        )
        // The saved recommendation is the evaluator's projection of the saved values.
        assertTrue(
            state.texts().any {
                it.startsWith("Avec modifications\nQuote\nQuantity: 5\nCheck stock")
            }
        )
        assertEquals("Check stock", state.form("note"))
        assertEquals("30", state.form("days"))
        // Without autosave or a subscription, a quiet tick redraws once a minute, never asking.
        assertEquals(60_000L, state.delay)
        assertTrue(state.act("tick"))
        advanceUntilIdle()
        assertEquals(1, server.calls.size)

        val member = Server()
        val reader = opened(member, host(member, owner = false))
        assertEquals(
            listOf("tab:private", "tab:discussion"),
            reader.actions().filter { it.startsWith("tab:") },
        )
    }

    @Test
    fun privateWritesUseManageAndReadsUseReadWithExactArguments() = runTest {
        val server = Server()
        val state = opened(server, host(server))

        replaceSaved(state)
        advanceUntilIdle()
        assertEquals(
            true to
                buildJsonObject {
                    put("op", "save")
                    put("blockId", "quote")
                    put("expectedRevision", 3)
                    put("requestId", "00000000-0000-4000-8000-000000000004")
                    put("source", source)
                    put("values", JsonObject(emptyMap()))
                    put("note", "Check stock")
                    put("anchor", "")
                    put("pinned", true)
                    put("days", 30)
                    put("scenarios", JsonArray(emptyList()))
                },
            server.calls.last(),
        )

        state.act("tab:data")
        advanceUntilIdle()
        state.edit("limit", "5")
        advanceUntilIdle()
        server.answer = { _, _ ->
            buildJsonObject {
                put("rows", buildJsonArray { add(buildJsonObject { put("id", "a") }) })
                put("nextCursor", "next")
            }
        }
        assertTrue(state.act("load"))
        advanceUntilIdle()
        assertEquals(
            false to
                buildJsonObject {
                    put("op", "query")
                    put("kind", "conversation")
                    put("id", "self")
                    put("limit", 5)
                },
            server.calls.last(),
        )
        assertTrue("next" in state.actions())
        assertTrue(state.act("next"))
        advanceUntilIdle()
        assertEquals("next", server.calls.last().second.string("cursor"))
        assertFalse(server.calls.last().first)
    }

    @Test
    fun failuresKeepHttpStatusOnlyWhenTheOutcomeIsKnown() = runTest {
        assertEquals(
            buildJsonObject {
                put("status", 409)
                put("message", "Revision changed")
            },
            replyWorkspaceFailure(ApiException(409, "Revision changed")),
        )
        assertEquals(
            500,
            replyWorkspaceFailure(ApiException(500, "boom"))["status"]?.jsonPrimitive?.int,
        )
        for (unknown in
            listOf(
                ConnectionException(IOException("timeout")),
                ApiException(503, "Installation unavailable"),
                ApiException(502, "<html>", explained = false),
                kotlinx.coroutines.CancellationException("left"),
            )) {
            val failure = replyWorkspaceFailure(unknown)
            assertFalse("status" in failure)
            assertTrue(failure.string("message").isNotBlank())
        }

        // An unknown outcome blocks edits until the original request is checked again.
        val server = Server()
        val state = opened(server, host(server))
        server.answer = { _, _ -> throw ConnectionException(IOException("reset")) }
        replaceSaved(state)
        advanceUntilIdle()
        assertEquals(listOf("retry"), state.actions())
        val original = server.calls.last().second
        server.answer = { _, _ -> book }
        state.act("retry")
        advanceUntilIdle()
        assertEquals(original, server.calls.last().second)
        assertTrue(server.calls.last().first)

        // A conflict is known: no retry, the revision changed.
        server.answer = { _, _ -> throw ApiException(409, "Revision changed") }
        state.act("save")
        advanceUntilIdle()
        assertTrue(state.model["conflict"]?.jsonPrimitive?.boolean == true)
        assertFalse("retry" in state.actions())
    }

    @Test
    fun anUnknownWriteStaysCheckableAfterAReload() = runTest {
        val cache = ReplyWorkspaceCache(folder.newFolder("retry"))
        val server = Server()
        val state = opened(server, host(server, cache = cache))
        server.answer = { _, _ -> throw ConnectionException(IOException("reset")) }
        replaceSaved(state)
        advanceUntilIdle()
        val stored =
            cache.read("origin+installation\u0000account", "chat", "card\u0000quote", "69b9b8b9")
        assertEquals("save", (stored?.get("retry") as? JsonObject)?.string("op"))

        // A reopened panel offers the check before the installation answers.
        val pending = CompletableDeferred<JsonObject>()
        val offline = Server()
        offline.answer = { _, _ -> pending.await() }
        val reopened = ReplyWorkspaceState(key, "69b9b8b9", workers())
        reopened.bind(block(), host(offline, cache = cache)) { _, _ -> }
        reopened.show()
        advanceUntilIdle()
        assertTrue("retry" in reopened.model)

        // Views without the save's effect leave it to check; retrying settles it.
        pending.complete(book)
        advanceUntilIdle()
        assertTrue("retry" in reopened.model)
        assertEquals(listOf("retry"), reopened.actions())
        offline.answer = { _, _ -> book }
        assertTrue(reopened.act("retry"))
        advanceUntilIdle()
        assertTrue(offline.calls.last().first)
        assertFalse("retry" in reopened.model)
        assertFalse(
            "retry" in
                cache
                    .read("origin+installation\u0000account", "chat", "card\u0000quote", "69b9b8b9")
                    .orEmpty()
        )
    }

    @Test
    fun aWriteStaysCheckableWhenTheProgramFailsOnItsAnswer() = runTest {
        val cache = ReplyWorkspaceCache(folder.newFolder("broken"))
        val server = Server()
        val base = host(server, cache = cache)
        var broken = false
        val failing =
            ReplyWorkspaceHost(
                chat = base.chat,
                owner = base.owner,
                fr = base.fr,
                evaluate = { input ->
                    if (broken && input.string("event") == "received") null else engine(input)
                },
                call = base.call,
                copyLink = base.copyLink,
                cache = base.cache,
                scope = base.scope,
                now = base.now,
                uuid = base.uuid,
                io = base.io,
            )
        val state = opened(server, failing)
        broken = true
        replaceSaved(state)
        advanceUntilIdle()
        assertTrue(state.unavailable)
        assertTrue(state.view.isEmpty())
        assertFalse("waiting" in state.model)
        assertEquals("save", (state.model["retry"] as? JsonObject)?.string("op"))
        fun stored() =
            cache.read("origin+installation\u0000account", "chat", "card\u0000quote", "69b9b8b9")
        assertTrue("retry" in stored().orEmpty())

        // A definite answer to the check is cached too, so the request never comes back.
        broken = false
        server.answer = { _, _ -> throw ApiException(400, "Bad request") }
        assertTrue(state.act("retry"))
        advanceUntilIdle()
        assertFalse("retry" in state.model)
        assertFalse("retry" in stored().orEmpty())
    }

    @Test
    fun aRequestWithoutRequestIdNeverBecomesACheckMarker() = runTest {
        val server = Server()
        val base = host(server)
        var broken = false
        val failing =
            ReplyWorkspaceHost(
                chat = base.chat,
                owner = base.owner,
                fr = base.fr,
                evaluate = { input ->
                    val output = engine(input)
                    when {
                        broken && input.string("event") == "received" -> null
                        // Receipt and policy commands (execute, cancel, configure) carry no
                        // requestId: they recover through their own checks.
                        broken && input.string("event") == "confirm" && output != null -> {
                            val model = output["model"] as JsonObject
                            val waiting = model["waiting"] as JsonObject
                            val command =
                                JsonObject(
                                    waiting - "requestId" + ("op" to JsonPrimitive("execute"))
                                )
                            JsonObject(
                                output + ("model" to JsonObject(model + ("waiting" to command)))
                            )
                        }
                        else -> output
                    }
                },
                call = base.call,
                copyLink = base.copyLink,
                cache = base.cache,
                scope = base.scope,
                now = base.now,
                uuid = base.uuid,
                io = base.io,
            )
        val state = opened(server, failing)
        broken = true
        replaceSaved(state)
        advanceUntilIdle()
        assertTrue(state.unavailable)
        assertFalse("waiting" in state.model)
        assertFalse("retry" in state.model)
    }

    @Test
    fun aReopenedPanelAsksAgainOnlyWhileItsCopyIsNotLoaded() = runTest {
        val server = Server()
        server.answer = { _, _ -> throw ConnectionException(IOException("offline")) }
        val state = ReplyWorkspaceState(key, "69b9b8b9", workers())
        state.bind(block(), host(server), { _, _ -> })
        state.show()
        advanceUntilIdle()
        assertEquals(1, server.calls.size)

        server.answer = { _, _ -> book }
        state.show()
        advanceUntilIdle()
        assertEquals(2, server.calls.size)
        assertTrue("tab:private" in state.actions())

        // A loaded panel only renders again.
        state.show()
        advanceUntilIdle()
        assertEquals(2, server.calls.size)

        // Reopening after a QuickJS failure re-evaluates and recovers.
        var failEval = false
        val base = host(server)
        val flaky =
            ReplyWorkspaceHost(
                chat = base.chat,
                owner = base.owner,
                fr = base.fr,
                evaluate = { input -> if (failEval) null else engine(input) },
                call = base.call,
                copyLink = base.copyLink,
                cache = base.cache,
                scope = base.scope,
                now = base.now,
                uuid = base.uuid,
                io = base.io,
            )
        val recovering = opened(server, flaky)
        failEval = true
        assertTrue(recovering.act("reload"))
        advanceUntilIdle()
        assertTrue(recovering.unavailable)

        failEval = false
        recovering.show()
        advanceUntilIdle()
        assertFalse(recovering.unavailable)
        assertTrue("tab:private" in recovering.actions())
    }

    @Test
    fun aSecondTapWaitsForTheRequestInFlight() = runTest {
        val server = Server()
        val state = opened(server, host(server))
        val answer = CompletableDeferred<JsonObject>()
        server.answer = { _, _ -> answer.await() }

        replaceSaved(state)
        assertFalse(state.act("save"))
        advanceUntilIdle()
        assertTrue(state.requesting)
        assertFalse(state.act("save"))
        assertFalse(state.act("tick"))
        assertFalse(state.act("reload"))
        assertEquals(2, server.calls.size)

        answer.complete(book)
        advanceUntilIdle()
        assertFalse(state.busy)
        assertTrue(state.texts().contains("Enregistré"))
        assertTrue(state.act("reload"))
    }

    @Test
    fun restoreReplacesEditsAndScenariosThroughTheBlock() = runTest {
        val server = Server()
        val links = mutableListOf<String>()
        var restored: Pair<JsonObject, JsonArray>? = null
        val state = opened(server, host(server, links = links)) { v, s -> restored = v to s }

        state.act("restore")
        advanceUntilIdle()
        assertEquals(buildJsonObject { put("qty", 5) }, restored?.first)
        assertEquals(saved["scenarios"], restored?.second)

        state.act("copy")
        advanceUntilIdle()
        assertEquals(listOf("quote"), links)
    }

    @Test
    fun snapshotsArePartitionedStaleOfflineAndPurgedOnRevocation() = runTest {
        val directory = folder.newFolder("workspaces")
        val cache = ReplyWorkspaceCache(directory)
        val model = buildJsonObject { put("book", book) }
        cache.write("a\u0000one", "chat", "quote", "r1", model)
        assertEquals(model, cache.read("a\u0000one", "chat", "quote", "r1"))
        assertNull(cache.read("a\u0000two", "chat", "quote", "r1"))
        assertNull(cache.read("b\u0000one", "chat", "quote", "r1"))
        assertNull(cache.read("a\u0000one", "other", "quote", "r1"))
        assertNull(cache.read("a\u0000one", "chat", "other", "r1"))
        // A new block revision drops the old snapshot.
        assertNull(cache.read("a\u0000one", "chat", "quote", "r2"))
        assertNull(cache.read("a\u0000one", "chat", "quote", "r1"))
        cache.write("a\u0000one", "chat", "quote", "r1", model)
        cache.clear()
        assertNull(cache.read("a\u0000one", "chat", "quote", "r1"))
        // Deleting a chat removes all its snapshots and keeps the others.
        cache.write("a\u0000one", "chat", "quote", "r1", model)
        cache.write("a\u0000one", "chat", "other", "r1", model)
        cache.write("a\u0000one", "kept", "quote", "r1", model)
        cache.write("a\u0000two", "chat", "quote", "r1", model)
        cache.write("b\u0000one", "chat", "quote", "r1", model)
        cache.removeChat("a\u0000one", "chat")
        assertNull(cache.read("a\u0000one", "chat", "quote", "r1"))
        assertNull(cache.read("a\u0000two", "chat", "quote", "r1"))
        assertEquals(model, cache.read("b\u0000one", "chat", "quote", "r1"))
        assertNull(cache.read("a\u0000one", "chat", "other", "r1"))
        assertEquals(model, cache.read("a\u0000one", "kept", "quote", "r1"))
        // An interrupted write leaves a backup copy; read recovers it unless it expired.
        val beforeBak = directory.list().orEmpty().toSet()
        cache.write("a\u0000one", "chat", "backup-fresh", "r1", model)
        val freshFile = directory.listFiles().orEmpty().first { it.name !in beforeBak }
        val freshBak = java.io.File(directory, "${freshFile.name}.bak")
        check(freshFile.renameTo(freshBak))
        assertEquals(model, cache.read("a\u0000one", "chat", "backup-fresh", "r1"))
        val expiredBak = java.io.File(directory, "${freshFile.name}.bak")
        check(freshFile.renameTo(expiredBak))
        check(expiredBak.setLastModified(System.currentTimeMillis() - 8L * 24 * 60 * 60 * 1000))
        assertNull(cache.read("a\u0000one", "chat", "backup-fresh", "r1"))
        assertFalse(expiredBak.exists())

        // An interrupted write leaves only a backup and an unfinished copy: both go.
        cache.write("a\u0000one", "chat", "quote", "r1", model)
        val names = directory.list().orEmpty().toSet()
        cache.write("a\u0000one", "chat", "other", "r1", model)
        val written = directory.listFiles().orEmpty().first { it.name !in names }
        check(written.renameTo(java.io.File(directory, "${written.name}.bak")))
        java.io.File(directory, "${written.name}.new").writeText("partial")
        cache.removeChat("a\u0000one", "chat")
        assertTrue(directory.list().orEmpty().none { it.startsWith(written.name) })
        assertEquals(model, cache.read("a\u0000one", "kept", "quote", "r1"))
        // A session discarded before a removal never writes its snapshot after it.
        cache.write("a\u0000one", "late", "quote", "r1", model) { false }
        assertNull(cache.read("a\u0000one", "late", "quote", "r1"))
        cache.clear()

        // The last received model is saved, then opened stale before the next response.
        val server = Server()
        opened(server, host(server, cache = cache))
        val stored =
            cache.read("origin+installation\u0000account", "chat", "card\u0000quote", "69b9b8b9")
        assertEquals(book, stored?.get("book"))
        assertFalse(listOf("waiting", "stale", "confirm").any { it in stored.orEmpty() })
        val offline = Server()
        val pending = CompletableDeferred<JsonObject>()
        offline.answer = { _, _ -> pending.await() }
        val reopened = ReplyWorkspaceState(key, "69b9b8b9", workers())
        reopened.bind(block(), host(offline, cache = cache)) { _, _ -> }
        reopened.show()
        advanceUntilIdle()
        assertTrue(reopened.model["stale"]?.jsonPrimitive?.boolean == true)
        assertTrue(reopened.texts().any { it.startsWith("Instantané ancien") })
        assertTrue("tab:private" in reopened.actions())

        // Revocation purges the snapshot and shows only the server's message.
        pending.completeExceptionally(ApiException(403, "Access revoked"))
        advanceUntilIdle()
        // Only the explanation and alert flag stay, as on the web: no revoked flag outlives it,
        // the announcement is assertive, and passive block renders do not overwrite it.
        assertEquals(
            buildJsonObject {
                put("message", "Access revoked")
                put("alert", "Access revoked")
            },
            reopened.model,
        )
        assertEquals(listOf("Access revoked"), reopened.texts())
        assertTrue(workspaceAnnouncement(reopened.model, reopened.view).assertive)
        reopened.render()
        advanceUntilIdle()
        assertEquals(listOf("Access revoked"), reopened.texts())
        assertNull(
            cache.read("origin+installation\u0000account", "chat", "card\u0000quote", "69b9b8b9")
        )

        // Opening again starts over from the installation.
        offline.answer = { _, _ -> book }
        reopened.show()
        advanceUntilIdle()
        assertEquals(buildJsonObject { put("op", "list") }, offline.calls.last().second)
        assertTrue("tab:private" in reopened.actions())
        // Once access returns, answers are saved offline again.
        assertEquals(
            book,
            cache
                .read("origin+installation\u0000account", "chat", "card\u0000quote", "69b9b8b9")
                ?.get("book"),
        )
    }

    @Test
    fun registryKeepsModelsPerRevisionAndDropsThemPerConversation() = runTest {
        val workspaces = ReplyWorkspaces(workers())
        assertNull(workspaces.find(key, "r1"))
        val first = workspaces.state(key, "r1")
        assertSame(first, workspaces.find(key, "r1"))
        assertSame(first, workspaces.state(key, "r1"))
        val server = Server()
        first.bind(block(), host(server)) { _, _ -> }
        first.show()
        advanceUntilIdle()
        assertTrue(first.act("render"))
        advanceUntilIdle()
        // A new revision discards the earlier model: it no longer acts.
        val revised = workspaces.state(key, "r2")
        assertNotSame(first, revised)
        assertFalse(first.act("render"))
        assertSame(revised, workspaces.find(key, "r2"))
        workspaces.discard("chat")
        assertNotSame(revised, workspaces.state(key, "r2"))
        assertNotSame(
            workspaces.state(key.copy(chat = "other"), "r2"),
            workspaces.state(key, "r2"),
        )

        // An open panel stays open on a fresh model of the new revision.
        val open = workspaces.state(key, "r3").also { it.open = true }
        val reopened = workspaces.find(key, "r4")
        assertNotSame(open, reopened)
        assertTrue(reopened?.open == true)
        assertEquals("r4", reopened?.revision)

        // Eviction never removes a model shown or the one just created: the oldest other goes,
        // even open once its panel left the screen, as on the web.
        val shown = ReplyWorkspaces(workers())
        val models =
            List(32) {
                shown.state(key.copy(chat = "open-$it"), "r").also { model ->
                    model.open = true
                    model.attached = 1
                }
            }
        val newest =
            shown.state(key, "r").also {
                it.open = true
                it.attached = 1
            }
        assertSame(newest, shown.find(key, "r"))
        assertTrue(models.all { shown.find(it.key, "r") === it })
        models[0].attached = 0
        shown.state(key.copy(chat = "later"), "r")
        assertNull(shown.find(models[0].key, "r"))
        assertTrue(models.drop(1).all { shown.find(it.key, "r") === it })
    }

    @Test
    fun fieldEditsMadeDuringAnEvaluationAreKept() = runTest {
        val server = Server()
        val base = host(server)
        val gate = CompletableDeferred<Unit>()
        var hold = false
        val slow =
            ReplyWorkspaceHost(
                chat = base.chat,
                owner = base.owner,
                fr = base.fr,
                evaluate = { input ->
                    if (hold && input.string("event") == "render") {
                        hold = false
                        gate.await()
                    }
                    engine(input)
                },
                call = base.call,
                copyLink = base.copyLink,
                cache = base.cache,
                scope = base.scope,
                now = base.now,
                uuid = base.uuid,
                io = base.io,
            )
        val state = opened(server, slow)
        hold = true
        state.edit("note", "first")
        // The render evaluating "first" is now suspended inside the program.
        runCurrent()
        assertFalse(hold)
        state.edit("note", "second")
        gate.complete(Unit)
        advanceUntilIdle()
        // The program answered with "first", but the field typed meanwhile wins.
        assertEquals("second", state.form("note"))
        assertTrue(
            state
                .texts()
                .contains(
                    "La vue enregistrée diffère du bloc. Restaurez-la, ou enregistrez pour la remplacer."
                )
        )
    }

    @Test
    fun aTapDuringATickIsNotLost() = runTest {
        val server = Server()
        val hold = Hold()
        val state = opened(server, holding(server, hold))
        assertEquals(60_000L, state.delay)

        hold.event = "tick"
        assertTrue(state.act("tick"))
        // The quiet tick is now suspended inside the program.
        runCurrent()
        assertNull(hold.event)
        // The tap is queued, not refused; a second tap and another tick still are.
        assertTrue(state.act("tab:discussion"))
        assertTrue(state.busy)
        assertFalse(state.act("tab:data"))
        assertFalse(state.act("tick"))
        hold.gate.complete(Unit)
        advanceUntilIdle()
        assertEquals("tab:discussion", state.selectedTab())
        assertFalse(state.busy)

        // A tap during an autosave tick waits for the save it starts, then runs.
        val saver = Server()
        saver.answer = { _, _ -> emptyBook }
        val autosave = Hold()
        val draft = ReplyWorkspaceState(key, "69b9b8b9", workers())
        draft.bind(block(), holding(saver, autosave)) { _, _ -> }
        draft.show()
        advanceUntilIdle()
        assertTrue(draft.act("auto"))
        advanceUntilIdle()
        assertEquals(3_000L, draft.delay)
        draft.edit("note", "Draft")
        advanceUntilIdle()
        val saving = CompletableDeferred<JsonObject>()
        saver.answer = { _, _ -> saving.await() }
        autosave.event = "tick"
        assertTrue(draft.act("tick"))
        runCurrent()
        assertTrue(draft.act("tab:discussion"))
        autosave.gate.complete(Unit)
        advanceUntilIdle()
        assertTrue(draft.requesting)
        assertEquals("save", saver.calls.last().second.string("op"))
        assertEquals("tab:private", draft.selectedTab())
        saving.complete(emptyBook)
        advanceUntilIdle()
        assertEquals("tab:discussion", draft.selectedTab())
        assertFalse(draft.busy)

        // A tap queued during a tick whose write fails with an unknown outcome is dropped once
        // the settled view hides its button, instead of bypassing reconciliation.
        val dropServer = Server()
        dropServer.answer = { _, _ -> emptyBook }
        val dropHold = Hold()
        val dropDraft = ReplyWorkspaceState(key, "69b9b8b9", workers())
        dropDraft.bind(block(), holding(dropServer, dropHold)) { _, _ -> }
        dropDraft.show()
        advanceUntilIdle()
        assertTrue(dropDraft.act("auto"))
        advanceUntilIdle()
        dropDraft.edit("note", "Draft 2")
        advanceUntilIdle()
        val failing = CompletableDeferred<JsonObject>()
        dropServer.answer = { _, _ -> failing.await() }
        dropHold.event = "tick"
        assertTrue(dropDraft.act("tick"))
        runCurrent()
        assertTrue(dropDraft.act("save"))
        dropHold.gate.complete(Unit)
        advanceUntilIdle()
        val callsBefore = dropServer.calls.size
        failing.completeExceptionally(IOException("Connection dropped"))
        advanceUntilIdle()
        assertEquals(callsBefore, dropServer.calls.size)
        assertEquals(listOf("retry"), dropDraft.actions())
    }

    @Test
    fun aFieldKeepsItsSectionKeyWhenCardsAppearBeforeIt() = runTest {
        val server = Server()
        server.answer = { _, _ -> emptyBook }
        val state = ReplyWorkspaceState(key, "69b9b8b9", workers())
        state.bind(block(), host(server)) { _, _ -> }
        state.show()
        advanceUntilIdle()
        fun sections() = workspaceSections(state.view)
        fun note() =
            sections().single { section -> section.items.any { it.string("name") == "note" } }
        assertTrue(sections().none { it.card.isNotEmpty() })
        assertEquals("field:note", note().key)
        assertEquals(
            listOf("field:note", "field:days"),
            sections().filter { it.kind == "field" }.map { it.key },
        )
        // Keys stay unique, so Compose never confuses two sections.
        assertEquals(sections().size, sections().map { it.key }.toSet().size)

        // The first save adds the saved view and the comparison above the draft.
        server.answer = { _, _ -> book }
        state.edit("note", "Check stock")
        advanceUntilIdle()
        assertTrue(state.act("save"))
        advanceUntilIdle()
        val keys = sections().map { it.key }
        assertTrue(keys.indexOf("card:saved") in 0 until keys.indexOf("field:note"))
        assertTrue(keys.indexOf("card:compare") in 0 until keys.indexOf("field:note"))
        assertEquals("field:note", note().key)
        assertEquals(keys.size, keys.toSet().size)
    }

    @Test
    @Config(sdk = [36], qualifiers = "w412dp-h2400dp-mdpi")
    fun aFocusedFieldKeepsFocusWhenCardsAppearBeforeIt() {
        val server = Server()
        server.answer = { _, _ -> emptyBook }
        val host =
            ReplyWorkspaceHost(
                chat = "chat",
                owner = true,
                fr = true,
                evaluate = engine,
                call = server::call,
                copyLink = {},
            )
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
        val state = ReplyWorkspaceState(key, "69b9b8b9", scope)
        compose.setContent { ReplyWorkspacePanel(state, block(), host) { _, _ -> } }
        // The model runs on the main looper, as in the view model.
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy && "tab:private" in state.actions()
        }
        compose.onNodeWithText("Brouillon privé").performTextInput("Check stock")
        compose.onNodeWithText("Brouillon privé").assertIsFocused()

        server.answer = { _, _ -> book }
        compose.runOnIdle { assertTrue(state.act("save")) }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy && state.view.any { it.string("card") == "saved" }
        }
        compose.onNodeWithText("Ma vue enregistrée").assertExists()
        // The draft kept its text field, so focus and the keyboard stay while typing.
        compose.onNodeWithText("Brouillon privé").assertIsFocused()
        scope.cancel()
    }

    @Test
    fun ticksKeepTheirDeadlineAndStopWhenNotResumedOrHidden() {
        val owner =
            object : LifecycleOwner {
                val registry = LifecycleRegistry.createUnsafe(this)
                override val lifecycle: Lifecycle = registry
            }
        owner.registry.currentState = Lifecycle.State.RESUMED
        var ticks = 0
        var delayMillis by mutableLongStateOf(3000L)
        var active by mutableStateOf(true)
        var noise by mutableIntStateOf(0)
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CompositionLocalProvider(LocalLifecycleOwner provides owner) {
                // Outputs that keep the delay (typing, playback) never postpone the next tick.
                noise.let { ReplyWorkspaceTicks(delayMillis, active) { ticks++ } }
            }
        }
        compose.mainClock.advanceTimeBy(1000)
        noise++
        Snapshot.sendApplyNotifications()
        compose.mainClock.advanceTimeBy(1000)
        noise++
        Snapshot.sendApplyNotifications()
        compose.mainClock.advanceTimeBy(1100)
        assertEquals(1, ticks)
        // One tick per interval, never stacked.
        compose.mainClock.advanceTimeBy(3000)
        assertEquals(2, ticks)

        // A new delay restarts the deadline.
        compose.mainClock.advanceTimeBy(1000)
        delayMillis = 4000L
        Snapshot.sendApplyNotifications()
        compose.mainClock.advanceTimeBy(3000)
        assertEquals(2, ticks)
        compose.mainClock.advanceTimeBy(1100)
        assertEquals(3, ticks)

        compose.mainClock.advanceTimeBy(1000)
        owner.registry.currentState = Lifecycle.State.STARTED
        compose.mainClock.advanceTimeBy(8000)
        assertEquals(3, ticks)
        owner.registry.currentState = Lifecycle.State.RESUMED
        compose.mainClock.advanceTimeBy(4100)
        assertEquals(4, ticks)

        active = false
        Snapshot.sendApplyNotifications()
        compose.mainClock.advanceTimeBy(9000)
        assertEquals(4, ticks)
    }

    /** Runs the main looper, where the models live as in the view model, until [done]. */
    private fun idleUntil(done: () -> Boolean) {
        val deadline = System.currentTimeMillis() + 30_000
        while (true) {
            ShadowLooper.idleMainLooper()
            if (done()) return
            check(System.currentTimeMillis() < deadline) { "timed out" }
            Thread.sleep(5)
        }
    }

    @Test
    fun closingTheAppWithAWriteInFlightLeavesNoMarker() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val store = ViewModelStore()
        val vm =
            ViewModelProvider(
                store,
                viewModelFactory {
                    initializer { CairnViewModel(application, MemoryVault(), beaconOrigin = "") }
                },
            )[CairnViewModel::class.java]
        val cache = ReplyWorkspaceCache(folder.newFolder("closing"))
        val partition = "origin+installation\u0000account"
        val server = Server()
        server.answer = { _, _ -> book }
        val host =
            ReplyWorkspaceHost(
                chat = "chat",
                owner = true,
                fr = true,
                evaluate = engine,
                call = server::call,
                copyLink = {},
                cache = cache,
                scope = partition,
            )
        val state = vm.replyWorkspaces.state(key, "69b9b8b9")
        state.bind(block(), host) { _, _ -> }
        state.show()
        idleUntil { !state.busy && "tab:private" in state.actions() }

        // The replacing save is sent and never answered.
        val sent = CompletableDeferred<Unit>()
        server.answer = { _, _ ->
            sent.complete(Unit)
            awaitCancellation()
        }
        assertTrue(state.act("save"))
        idleUntil { !state.busy }
        assertEquals("replace", state.model["confirm"]?.jsonPrimitive?.content)
        assertTrue(state.act("confirm"))
        idleUntil { sent.isCompleted }
        assertTrue(state.requesting)

        // The activity finishes: closing the app is no failure, so nothing is left to check.
        store.clear()
        // Leaves time for a write that would record the outcome as unknown.
        val settled = System.currentTimeMillis() + 2_000
        idleUntil { System.currentTimeMillis() > settled }
        val stored = cache.read(partition, "chat", "card\u0000quote", "69b9b8b9")
        assertFalse("retry" in stored.orEmpty())
        assertFalse(state.act("retry"))
    }

    @Test
    @Config(sdk = [36], qualifiers = "w412dp-h2400dp-mdpi")
    fun aConversationThatLeavesTheListKeepsAnOpenPanelSayingSo() {
        val cache = ReplyWorkspaceCache(folder.newFolder("gone"))
        val partition = "origin+installation\u0000account"
        val server = Server()
        server.answer = { _, _ -> book }
        val host =
            ReplyWorkspaceHost(
                chat = "chat",
                owner = true,
                fr = true,
                evaluate = engine,
                call = server::call,
                copyLink = {},
                cache = cache,
                scope = partition,
            )
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
        val workspaces = ReplyWorkspaces(scope)
        val state = workspaces.state(key, "69b9b8b9").also { it.open = true }
        val closed = workspaces.state(key.copy(block = "closed"), "69b9b8b9")
        compose.setContent { ReplyWorkspacePanel(state, block(), host) { _, _ -> } }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy && "tab:private" in state.actions()
        }

        // A write is in flight when the conversation leaves the list.
        val sent = CompletableDeferred<Unit>()
        server.answer = { _, _ ->
            sent.complete(Unit)
            awaitCancellation()
        }
        compose.runOnIdle { assertTrue(state.act("save")) }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy
        }
        compose.runOnIdle { assertTrue(state.act("confirm")) }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            sent.isCompleted
        }
        compose.runOnIdle { workspaces.discard("chat") }
        compose.waitForIdle()
        ShadowLooper.idleMainLooper()

        // The open panel stays and says why; nothing else is left to use.
        val notice = "Cette conversation n’est plus disponible."
        assertSame(state, workspaces.find(key, "69b9b8b9"))
        assertTrue(state.gone)
        assertFalse(state.busy)
        assertEquals(listOf(notice), state.texts())
        assertTrue(state.actions().isEmpty())
        compose.onNodeWithText(notice).assertExists()
        assertTrue(compose.onAllNodesWithText("Brouillon privé").fetchSemanticsNodes().isEmpty())
        assertTrue(
            compose.onAllNodesWithText("En attente de Cairn…").fetchSemanticsNodes().isEmpty()
        )

        // No request leaves it again, and the cancelled write leaves no marker.
        val calls = server.calls.size
        assertFalse(state.act("render"))
        assertFalse(state.act("retry"))
        compose.waitForIdle()
        ShadowLooper.idleMainLooper()
        assertEquals(calls, server.calls.size)
        assertFalse(
            "retry" in cache.read(partition, "chat", "card\u0000quote", "69b9b8b9").orEmpty()
        )

        // A closed panel of that conversation goes; closing the open one lets a new one start.
        assertNull(workspaces.find(closed.key, "69b9b8b9"))
        state.open = false
        assertNull(workspaces.find(key, "69b9b8b9"))
        val fresh = workspaces.state(key, "69b9b8b9")
        assertNotSame(state, fresh)
        assertFalse(fresh.gone)
        scope.cancel()
    }

    @Test
    @Config(sdk = [36], qualifiers = "w412dp-h2400dp-mdpi")
    fun theWaitAndRequestOutcomesAreAnnouncedByRegionsThatStayComposed() {
        val server = Server()
        server.answer = { _, _ -> emptyBook }
        val host =
            ReplyWorkspaceHost(
                chat = "chat",
                owner = true,
                fr = true,
                evaluate = engine,
                call = server::call,
                copyLink = {},
            )
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
        val state = ReplyWorkspaceState(key, "69b9b8b9", scope)
        compose.setContent { ReplyWorkspacePanel(state, block(), host) { _, _ -> } }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy && "tab:private" in state.actions()
        }
        val live = SemanticsMatcher.keyIsDefined(SemanticsProperties.LiveRegion)
        fun regions() = compose.onAllNodes(live).fetchSemanticsNodes()
        fun region(description: String, mode: LiveRegionMode) =
            compose
                .onAllNodes(
                    hasContentDescription(description, substring = true) and
                        SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, mode)
                )
                .fetchSemanticsNodes()
        // The opening announces nothing, and both regions are already there: idle, each has no
        // description and is hidden, so TalkBack does not stop on an empty node.
        val idle = regions()
        assertEquals(2, idle.size)
        fun quiet(node: SemanticsNode) =
            SemanticsProperties.ContentDescription !in node.config &&
                SemanticsProperties.HideFromAccessibility in node.config
        assertTrue(idle.all(::quiet))

        // The wait is announced by the region that was composed before the request.
        val gate = CompletableDeferred<Unit>()
        server.answer = { _, _ ->
            gate.await()
            book
        }
        compose.onNodeWithText("Brouillon privé").performTextInput("Check stock")
        compose.runOnIdle { assertTrue(state.act("save")) }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            state.requesting
        }
        compose.waitForIdle()
        val waiting = region("En attente de Cairn…", LiveRegionMode.Polite)
        assertEquals(1, waiting.size)
        assertTrue(waiting.single().id in idle.map { it.id })
        assertFalse(SemanticsProperties.HideFromAccessibility in waiting.single().config)
        // The message region has said nothing yet, so it stays hidden.
        assertEquals(1, regions().count(::quiet))
        assertEquals(2, regions().size)

        // A success is polite.
        gate.complete(Unit)
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy && "Enregistré" in state.texts()
        }
        compose.waitForIdle()
        assertEquals(1, region("Enregistré", LiveRegionMode.Polite).size)
        assertTrue(region("En attente de Cairn…", LiveRegionMode.Polite).isEmpty())
        // The wait region is idle and hidden again.
        assertEquals(1, regions().count(::quiet))

        // An unknown outcome is assertive.
        val unknown = "Connexion indisponible. Le résultat est inconnu."
        server.answer = { _, _ -> throw ConnectionException(IOException("reset")) }
        compose.runOnIdle { assertTrue(state.act("save")) }
        compose.waitUntil(30_000) {
            ShadowLooper.idleMainLooper()
            !state.busy
        }
        if (state.model["confirm"] != null) {
            compose.runOnIdle { assertTrue(state.act("confirm")) }
            compose.waitUntil(30_000) {
                ShadowLooper.idleMainLooper()
                !state.busy && unknown in state.texts()
            }
        }
        compose.waitForIdle()
        // With the unknown-outcome notice that precedes the check, as on the web.
        val alert = region(unknown, LiveRegionMode.Assertive)
        assertEquals(1, alert.size)
        assertTrue(
            alert
                .single()
                .config[SemanticsProperties.ContentDescription]
                .single()
                .contains("Résultat inconnu. Vérifiez la demande avant toute modification.")
        )
        assertEquals(2, regions().size)
        scope.cancel()
    }
}
