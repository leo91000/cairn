package build.cairn.app.ui

import android.app.Application
import android.os.Looper
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.text.TextRange
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.app.initializeSynchronousWorkManager
import build.cairn.contracts.ChatFallback
import build.cairn.contracts.ComparisonCandidate
import build.cairn.contracts.PlanApproval
import build.cairn.contracts.StartModelComparisonInput
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.*
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** What a message reached before it failed decides what sending it again repeats. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class ComposerStateTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()
    private val server = MockWebServer()
    private val api = "/api/installations/fixture/api"
    private val calls = CopyOnWriteArrayList<Triple<String, String, String>>()
    private val busyAtChatWrite = CopyOnWriteArrayList<Boolean>()

    /** Answers a call before the default one does; null leaves it to the default. */
    @Volatile private var answer: (method: String, path: String) -> MockResponse? = { _, _ -> null }
    private lateinit var vm: CairnViewModel

    @Volatile private var open = true
    private val opened = mutableListOf<String>()
    private val launched = mutableListOf<String>()
    private var sent = 0
    private var planOutdated = 0

    private fun json(body: String, status: Int = 200) =
        MockResponse()
            .setHeader("Content-Type", "application/json")
            .setResponseCode(status)
            .setBody(body)

    private fun refusal(status: Int) = json("""{"error":"Refusé"}""", status)

    @Before
    fun connect() {
        initializeSynchronousWorkManager(app)
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val path = request.path!!.substringBefore('?')
                    val method = request.method!!
                    if (path.startsWith("$api/chats")) {
                        if (method != "GET") busyAtChatWrite += vm.state.value.busy
                        calls += Triple(method, path.removePrefix(api), request.body.readUtf8())
                    }

                    answer(method, path.removePrefix(api))?.let {
                        return it
                    }
                    return when {
                        path == "/api/installations" -> json(beaconInstallationsFixture())
                        path == "/api/account/session" -> json(beaconAccountFixture("fixture"))
                        path == "$api/projects" -> json("""{"projects":[]}""")
                        path == "$api/agents" -> json("""{"agents":[]}""")
                        path == "$api/skills" -> json("[]")
                        path == "$api/mcps" -> json("""{"mcps":[]}""")
                        path == "$api/chats" && method == "POST" ->
                            json(wireJson.encodeToString(Chat(id = CREATED)))
                        "/attachments/" in path && method == "PUT" ->
                            json(
                                wireJson.encodeToString(
                                    file(path.substringAfterLast('/')).copy(chatId = CREATED)
                                )
                            )
                        "/messages" in path ->
                            json(wireJson.encodeToString(ChatMessage(id = "accepted")))
                        path.endsWith("/pause") -> json(wireJson.encodeToString(Chat(id = CREATED)))
                        else -> json("{}")
                    }
                }
            }
        server.start()
        vm = CairnViewModel(app, MemoryVault(), beaconOrigin = "")
        until { vm.state.value.ready }
        val scope = CoroutineScope(Dispatchers.Main)
        val connected = scope.async { vm.connect(server.url("/").toString()) }
        until { connected.isCompleted }
        scope.cancel()
        until { vm.state.value.session.authenticated && !vm.state.value.busy }
    }

    @After
    fun close() {
        server.shutdown()
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    private fun until(done: () -> Boolean) {
        val limit = System.nanoTime() + TimeUnit.SECONDS.toNanos(20)
        while (!done()) {
            check(System.nanoTime() < limit) { "Timed out" }
            shadowOf(Looper.getMainLooper()).idle()
            Thread.sleep(5)
        }
    }

    private fun file(id: String) =
        ChatAttachment(id = id, name = "$id.txt", mediaType = "text/plain", size = 3)

    private fun staged(id: String) =
        DraftAttachment(file(id), java.io.File(app.cacheDir, id).apply { writeText("abc") }.path)

    private fun context(
        chatId: String?,
        held: Boolean = false,
        resumes: Boolean = false,
        provider: String = "claude",
    ) =
        SendContext(
            chatId = chatId,
            draftKey = chatId ?: KEY,
            provider = provider,
            knownProjects = emptyList(),
            planAvailable = true,
            responding = false,
            queued = false,
            held = held,
            resumesOnSend = resumes,
            open = { open },
            launch = { launched += it },
            planOutdated = { planOutdated++ },
            sent = { sent++ },
            openChat = { opened += it },
        )

    private fun ComposerState.sendAndWait(
        context: SendContext,
        mode: String = "queue",
        plan: Boolean = false,
        approval: PlanApproval? = null,
    ) {
        persist(vm, context.draftKey, vm.draftScope, if (context.chatId == null) PAGE else null)

        // A fast rejection can finish before send returns. Check busy while the server
        // still holds each request, and require this attempt to reach the server.
        busyAtChatWrite.clear()
        send(vm, context, mode, plan, approval)
        until { !vm.state.value.busy }
        assertTrue("Expected a chat write", busyAtChatWrite.isNotEmpty())
        assertTrue("Expected busy during every chat write", busyAtChatWrite.all { it })
    }

    private fun composer(text: String = "Bonjour", files: List<DraftAttachment> = emptyList()) =
        ComposerState(
            ChatDraft(
                text = text,
                attachments = files,
                target = ConversationTarget(MAIN_AGENT_ID, ""),
            )
        )

    private fun posts(path: String): List<JsonObject> =
        calls
            .filter { it.first == "POST" && it.second == path }
            .map { wireJson.parseToJsonElement(it.third).jsonObject }

    private fun sentIds() =
        posts("/chats/$CREATED/messages").map { it["id"]!!.jsonPrimitive.content }

    @Test
    fun acpDraftNeverMovesAnInstanceAcrossAgents() {
        val composer =
            ComposerState(ChatDraft(text = "Keep this", model = "work/pro", provider = ACP))
        assertTrue(composer.incompatibleAcpChoice("codex", "fast"))
        assertTrue(composer.incompatibleAcpChoice(ACP, "personal/fast"))
        assertFalse(composer.incompatibleAcpChoice(ACP, "work/fast"))
        val primary = newAgent().copy(provider = ACP, model = "work/fast")
        val secondary =
            primary.copy(id = java.util.UUID.randomUUID().toString(), model = "personal/fast")
        composer.agent = primary.id
        composer.changeAgent(secondary.id, listOf(primary, secondary))
        assertEquals("", composer.model)
        assertEquals("", composer.provider)
        assertEquals("Keep this", composer.text)
    }

    @Test
    fun `a chosen model follows the agent only within its coding agent`() {
        val (first, second, claude) = List(3) { java.util.UUID.randomUUID().toString() }
        fun agent(id: String, provider: String) =
            Agent(
                id = id,
                name = "Agent",
                provider = provider,
                access =
                    AccessPolicy(
                        mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                        skills = null,
                        mcps = null,
                        projects = null,
                    ),
                createdAt = 0,
                exclusiveNodes = emptyList(),
                plugins = emptyList(),
                revision = "",
            )
        val agents = listOf(agent(first, "codex"), agent(second, "codex"), agent(claude, "claude"))
        val composer =
            ComposerState(
                ChatDraft(
                    model = "gpt-5.5",
                    reasoning = "high",
                    speed = "fast",
                    target = ConversationTarget(first, ""),
                )
            )

        composer.changeAgent(second, agents)
        assertEquals("gpt-5.5", composer.model)

        composer.changeAgent(claude, agents)
        assertEquals(claude, composer.agent)
        assertEquals(listOf("", "", ""), composer.run { listOf(model, reasoning, speed) })

        // An agent deleted since used the same coding agent, or another one.
        composer.choose("claude", agentProvider = "claude", model = "opus")
        composer.changeAgent(first, agents.filter { it.id != claude })
        assertEquals("", composer.model)
        composer.choose("codex", agentProvider = "codex", model = "gpt-5.5")
        composer.changeAgent(second, agents.filter { it.id != first })
        assertEquals("gpt-5.5", composer.model)

        // An agent edited since moved to another coding agent.
        val moved = agents.map { if (it.id == first) agent(first, "claude") else it }
        composer.changeAgent(first, agents)
        composer.choose("codex", agentProvider = "codex", model = "gpt-5.5")
        composer.changeAgent(second, moved)
        assertEquals("gpt-5.5", composer.model)
        composer.changeAgent(first, moved)
        composer.choose("codex", agentProvider = "codex", model = "gpt-5.5")
        composer.changeAgent(claude, moved)
        assertEquals("", composer.model)

        // A coding agent chosen for the message stays with its model.
        composer.provider = "codex"
        composer.model = "gpt-5.5"
        composer.changeAgent(first, agents)
        composer.changeAgent(claude, agents)
        assertEquals("gpt-5.5", composer.model)
    }

    @Test
    fun `a choice made before the agent is read keeps its catalog until it is taken back`() {
        val composer = ComposerState(ChatDraft())
        assertEquals("", composer.codingAgent)

        composer.choose("codex", agentProvider = null, model = "gpt-5.5", reasoning = "high")
        assertEquals("codex", composer.codingAgent)
        // The agent, read since, uses another coding agent.
        composer.choose("codex", agentProvider = "claude", speed = "fast")
        assertEquals("codex", composer.codingAgent)
        assertEquals("codex", ComposerState(composer.draft(page = null)).codingAgent)

        composer.choose("codex", agentProvider = "claude", model = "", reasoning = "", speed = "")
        assertEquals("", composer.codingAgent)
        composer.choose("claude", agentProvider = "claude", model = "opus")
        assertEquals("", composer.codingAgent)

        // Restored with its model before the agent is read again.
        composer.choose("codex", agentProvider = null, reasoning = "high")
        assertEquals("", composer.codingAgent)
        composer.choose("codex", agentProvider = null, model = "gpt-5.5")
        assertEquals("codex", composer.codingAgent)
    }

    @Test
    fun `a choice stays with its catalog when the agent's coding agent changes`() {
        val composer = ComposerState(ChatDraft())
        assertEquals("claude", composer.sentProvider("claude"))
        assertEquals("", composer.sentProvider(null))

        composer.choose("codex", agentProvider = "codex", model = "gpt-5.5")
        assertEquals("codex", composer.sentProvider("codex"))
        assertEquals("codex", composer.sentProvider("claude"))
        assertEquals("", composer.sentProvider(null))

        composer.choose("codex", agentProvider = "claude", model = "")
        assertEquals("claude", composer.sentProvider("claude"))
    }

    private fun left(at: Long) =
        ChatFallback(
            at = at,
            provider = "codex",
            model = "gpt-6-sol",
            reasoning = "",
            speed = "",
            reason = "usage",
        )

    @Test
    fun `a model the conversation left for its fallback is chosen again only on purpose`() {
        val composer = ComposerState(ChatDraft())
        val sol = ChosenModel("codex", "gpt-6-sol")
        fun choose() {
            composer.provider = "codex"
            composer.choose(
                "codex",
                agentProvider = "codex",
                model = "gpt-6-sol",
                reasoning = "high",
            )
        }
        choose()
        composer.followFallback(left(1), sol)
        assertEquals("", composer.model)
        assertEquals("", composer.reasoning)
        assertEquals("claude", composer.sentProvider("claude"))

        // Chosen since: it stays, also when the page opens again on its draft.
        choose()
        composer.followFallback(left(1), sol)
        assertEquals("gpt-6-sol", composer.model)
        val reopened = ComposerState(composer.draft(page = null))
        reopened.followFallback(left(1), sol)
        assertEquals("gpt-6-sol", reopened.model)

        // The message sent with it moved again. Another model is no way back, and stays.
        reopened.followFallback(left(2), sol)
        assertEquals("", reopened.model)
        composer.followFallback(left(2), ChosenModel("codex", "gpt-6-luna"))
        assertEquals("gpt-6-sol", composer.model)
    }

    @Test
    fun `a message brought back before the agent is read leaves its coding agent to the server`() {
        val message = ChatMessage(id = QUEUED, text = "Bonjour", model = "opus")
        val composer = ComposerState(ChatDraft())
        composer.choose("codex", agentProvider = null, model = "gpt-5.5")
        composer.edit(message, agentProvider = null)
        assertEquals("", composer.codingAgent)

        val restored = ComposerState(ChatDraft())
        restored.restore(listOf(message), agentProvider = null)
        assertEquals("", restored.codingAgent)
        assertEquals("opus", restored.model)
    }

    @Test
    fun `a first message creates its conversation, then opens it on the message`() {
        val composer = composer()

        composer.sendAndWait(context(null))

        assertEquals(1, posts("/chats").size)
        assertEquals(listOf(CREATED), opened)
        assertEquals(1, sent)
        assertEquals("", composer.text)
        // The page, back from the back stack, starts another conversation.
        assertNull(composer.createdId)
        assertEquals("", composer.submissionId)
        val handed = vm.firstMessages.getValue(CREATED).message
        assertEquals("Bonjour", handed.text)
        assertEquals(sentIds().single(), handed.id)
        assertEquals(handed, composer.outgoing)
        assertEquals(handed.id, composer.acceptedMessage)
        assertEquals("", vm.chatDrafts.getValue(KEY).text)
    }

    @Test
    fun `a page closed meanwhile keeps the reader where they went`() {
        val composer = composer()
        vm.showDraft(KEY)
        answer = { method, path ->
            // The page closes while the message is on its way.
            if (method == "POST" && path.endsWith("/messages")) open = false
            null
        }

        composer.sendAndWait(context(null))

        assertEquals(emptyList<String>(), opened)
        assertEquals(CREATED, vm.sentDrafts[KEY])
        assertEquals("", vm.chatDrafts.getValue(KEY).text)
    }

    @Test
    fun `a plan request stays on in the conversation it created`() {
        composer().sendAndWait(context(null), plan = true)

        assertTrue(vm.chatDrafts.getValue(CREATED).plan)
    }

    @Test
    fun `a lost response reuses the conversation, the files and the identifier`() {
        val composer = composer(files = listOf(staged("one")))
        answer = { method, path ->
            if (method == "POST" && path.endsWith("/messages")) refusal(500) else null
        }

        composer.sendAndWait(context(null))

        assertEquals(CREATED, composer.createdId)
        assertNull(composer.outgoing)
        assertEquals("Bonjour", composer.text)
        val kept = vm.chatDrafts.getValue(KEY)
        assertEquals(CREATED, kept.created)
        assertEquals(composer.submissionId, kept.submissionId)

        answer = { _, _ -> null }
        composer.sendAndWait(context(null))

        assertEquals(1, posts("/chats").size)
        assertEquals(1, calls.count { it.first == "PUT" })
        assertEquals(2, sentIds().size)
        assertEquals(1, sentIds().distinct().size)
        assertEquals(emptyList<DraftAttachment>(), composer.attachments)
    }

    @Test
    fun `a failed submission never carries permission to send plaintext to a retry`() {
        val composer = composer("Test ")
        val fixture = "ghp_0123456789abcdefghij"
        composer.review.hide(composer.field, fixture)
        val marker = hiddenMarker.find(composer.text)!!.value
        composer.review.include(marker, composer.text)
        answer = { _, path -> if (path.endsWith("/messages")) refusal(500) else null }
        composer.sendAndWait(context(null))
        assertFalse(composer.draft(PAGE).toString().contains(fixture))
        assertFalse(vm.chatDrafts.getValue(KEY).toString().contains(fixture))
        composer.sendAndWait(context(null))
        val messages = posts("/chats/$CREATED/messages")
        assertTrue(messages.first()["allowSensitiveText"]!!.jsonPrimitive.boolean)
        assertEquals("Test $fixture", messages.first()["text"]!!.jsonPrimitive.content)
        assertFalse("allowSensitiveText" in messages.last())
        assertEquals("Test $marker", messages.last()["text"]!!.jsonPrimitive.content)
    }

    @Test
    fun `a retry repeats the first try though the agent was read since`() {
        val composer = composer()
        answer = { method, path ->
            if (method == "POST" && path.endsWith("/messages")) refusal(500) else null
        }
        composer.sendAndWait(context(null, provider = ""))
        composer.sendAndWait(context(null, provider = "claude"))

        assertEquals(1, posts("/chats/$CREATED/messages").distinct().size)
        assertEquals(2, sentIds().size)

        // Choosing the coding agent makes it another message.
        composer.provider = "claude"
        composer.sendAndWait(context(null, provider = "claude"))
        assertEquals(2, sentIds().distinct().size)
        composer.provider = ""

        // Nor does it matter that the agent is no longer read.
        composer.field.setTextAndPlaceCursorAtEnd("Encore")
        composer.sendAndWait(context(null, provider = "claude"))
        val resumed = ComposerState(composer.draft(PAGE))
        resumed.sendAndWait(context(null, provider = ""))
        val again = posts("/chats/$CREATED/messages").drop(3)
        assertEquals(2, again.size)
        assertEquals(1, again.distinct().size)
        assertEquals("claude", again.first()["provider"]!!.jsonPrimitive.content)

        // The same coding agent, chosen, is the same message; the conversation's new one is not.
        composer.provider = "claude"
        composer.sendAndWait(context(null, provider = "claude"))
        assertEquals(3, sentIds().distinct().size)
        composer.provider = ""
        composer.sendAndWait(context(null, provider = "codex"))
        assertEquals(4, sentIds().distinct().size)
    }

    @Test
    fun `a retry after the conversation moved to its fallback is the same message`() {
        answer = { method, path ->
            if (method == "POST" && path.endsWith("/messages")) refusal(500) else null
        }
        val sol = ChosenModel("codex", "gpt-6-sol")
        for (model in listOf("", "gpt-6-sol")) {
            val composer = composer()
            composer.model = model
            composer.sendAndWait(context(CREATED, provider = "codex"))
            // The page may have been opened again meanwhile.
            val reopened = ComposerState(composer.draft(page = null))
            reopened.followFallback(left(1), sol)
            reopened.sendAndWait(context(CREATED, provider = "claude"))
            assertEquals(1, sentIds().takeLast(2).distinct().size)
            // Lost for good, the first try must not bring the conversation back either.
            val retry = posts("/chats/$CREATED/messages").last()
            assertEquals("", retry["provider"]!!.jsonPrimitive.content)
            assertEquals("", retry["model"]!!.jsonPrimitive.content)
        }

        // Another model stays chosen: the move changes nothing to its message.
        val composer = composer()
        composer.model = "gpt-6-luna"
        composer.provider = "codex"
        composer.sendAndWait(context(CREATED, provider = "codex"))
        composer.followFallback(left(1), ChosenModel("codex", "gpt-6-luna"))
        composer.sendAndWait(context(CREATED, provider = "codex"))
        assertEquals(1, posts("/chats/$CREATED/messages").takeLast(2).distinct().size)
    }

    @Test
    fun `a message still sending its files when the conversation moves goes with it`() {
        // A model chosen besides the first one is no way back: it stays.
        val kept = mapOf("" to "", "gpt-6-sol" to "", "gpt-6-luna" to "codex")
        for ((model, provider) in kept) {
            val composer = composer(files = listOf(staged("one")))
            composer.provider = "codex"
            composer.model = model
            answer = { method, _ ->
                if (method == "PUT") composer.followFallback(left(1), ChosenModel("codex", model))
                null
            }
            composer.sendAndWait(context(CREATED, provider = "codex"))

            val message = posts("/chats/$CREATED/messages").last()
            assertEquals(provider, message["provider"]!!.jsonPrimitive.content)
            assertEquals(
                model.takeIf { provider.isNotEmpty() }.orEmpty(),
                message["model"]!!.jsonPrimitive.content,
            )
        }
    }

    @Test
    fun `a retry that joins the turn its first try started is the same message`() {
        val composer = composer()
        answer = { method, path ->
            if (method == "POST" && path.endsWith("/messages")) refusal(500) else null
        }
        composer.sendAndWait(context(CREATED))
        composer.sendAndWait(context(CREATED), mode = "steer")

        val tries = posts("/chats/$CREATED/messages")
        assertEquals(listOf("queue", "steer"), tries.map { it["mode"]!!.jsonPrimitive.content })
        assertEquals(1, sentIds().distinct().size)
    }

    @Test
    fun `a message changed after a failure goes out under another identifier`() {
        val composer = composer()
        answer = { method, path ->
            if (method == "POST" && path.endsWith("/messages")) refusal(500) else null
        }
        composer.sendAndWait(context(null))
        composer.field.setTextAndPlaceCursorAtEnd("Bonsoir")
        composer.sendAndWait(context(null))

        assertEquals(1, posts("/chats").size)
        assertEquals(2, sentIds().distinct().size)
    }

    @Test
    fun `an unacknowledged original stays ineligible for masking after rotation and reopening`() {
        val image =
            staged("image")
                .copy(attachment = file("image").copy(kind = "image", mediaType = "image/png"))
        val composer = composer(files = listOf(image))
        assertTrue(image.editableImage)
        answer = { method, _ -> if (method == "PUT") refusal(500) else null }
        composer.sendAndWait(context(null))

        assertEquals(1, calls.count { it.first == "PUT" })
        assertTrue(composer.submissionId.isNotBlank())
        val saver = ComposerState.saver(null)
        val saved = with(saver) { SaverScope { true }.save(composer) }
        val rotated = checkNotNull(saver.restore(checkNotNull(saved)))
        val reopened = ComposerState(vm.chatDrafts.getValue(KEY))
        for (page in listOf(rotated, reopened)) {
            assertTrue(page.uploadErrors.isEmpty())
            val kept = page.attachments.single()
            assertEquals(image.attachment.id, kept.attachment.id)
            assertTrue(kept.uploadAttempted)
            assertFalse(kept.editableImage)
        }
        answer = { _, _ -> null }
        rotated.sendAndWait(context(null))
        assertEquals(
            listOf("image", "image"),
            calls.filter { it.first == "PUT" }.map { it.second.substringAfterLast('/') },
        )
        assertEquals(1, sentIds().size)
    }

    @Test
    fun `agent replacement after a lost first reply needs a fresh global message identifier`() {
        val original = composer()
        answer = { _, path -> if (path.endsWith("/messages")) refusal(503) else null }
        original.sendAndWait(context(null, provider = "claude"))
        val previous = sentIds().single()
        assertEquals(CREATED, original.createdId)
        val restored = ComposerState(vm.chatDrafts.getValue(KEY))
        val next = java.util.UUID.randomUUID().toString()
        val secondChat = java.util.UUID.randomUUID().toString()
        restored.changeAgent(next, emptyList())
        restored.createdId = null
        answer = { method, path ->
            if (method == "POST" && path == "/chats")
                json(wireJson.encodeToString(Chat(id = secondChat)))
            else null
        }
        restored.sendAndWait(context(null, provider = "claude"))
        assertEquals(2, posts("/chats").size)
        val retry = posts("/chats/$secondChat/messages").single()
        assertEquals("Bonjour", retry.getValue("text").jsonPrimitive.content)
        assertNotEquals(previous, retry.getValue("id").jsonPrimitive.content)
    }

    @Test
    fun `rotation during an existing conversation upload preserves both retry identifiers`() =
        rotateBeforeLostResponse(context(CREATED), pauseCreation = false)

    @Test
    fun `rotation during a first message upload preserves both retry identifiers`() =
        rotateBeforeLostResponse(context(null), pauseCreation = false)

    @Test
    fun `a snapshot taken during creation picks up the retained conversation before retry`() =
        rotateBeforeLostResponse(context(null), pauseCreation = true)

    @Test
    fun `a multiline caption surviving rotation reuses the message after a lost response`() =
        rotateBeforeLostResponse(context(CREATED), pauseCreation = false, multiline = true)

    @Test
    fun `a legacy multiline retry key migrates without rescanning JSON escapes`() =
        rotateBeforeLostResponse(
            context(CREATED),
            pauseCreation = false,
            multiline = true,
            legacy = true,
        )

    @Test
    fun `a legacy first message keyed after creation keeps its retry ID`() =
        rotateBeforeLostResponse(
            context(null),
            pauseCreation = false,
            multiline = true,
            legacy = true,
        )

    private fun rotateBeforeLostResponse(
        context: SendContext,
        pauseCreation: Boolean,
        multiline: Boolean = false,
        legacy: Boolean = false,
    ) {
        val image =
            staged("image")
                .copy(
                    attachment = file("image").copy(kind = "image", mediaType = "image/png"),
                    visualRole = VisualRole.Capture,
                )
        val caption = if (multiline) "password=none\nContinuer après." else "Bonjour"
        val original = composer(caption, listOf(image))
        val pending = CountDownLatch(1)
        val resume = CountDownLatch(1)
        answer = { method, path ->
            if (if (pauseCreation) method == "POST" && path == "/chats" else method == "PUT") {
                pending.countDown()
                check(resume.await(20, TimeUnit.SECONDS))
            }
            if (method == "POST" && path.endsWith("/messages"))
                MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST)
            else null
        }
        val page = PAGE.takeIf { context.chatId == null }
        original.persist(vm, context.draftKey, vm.draftScope, page)
        original.send(vm, context, "queue", false)
        val saver = ComposerState.saver(null)
        val saved =
            try {
                until { pending.count == 0L }
                open = false
                assertTrue(original.submissionId.isNotBlank())
                assertEquals(
                    original.submissionId,
                    vm.chatDrafts.getValue(context.draftKey).submissionId,
                )
                with(saver) { SaverScope { true }.save(original) }
            } finally {
                resume.countDown()
            }
        until { !vm.state.value.busy }
        assertTrue(sentIds().isNotEmpty())
        val snapshot = checkNotNull(saver.restore(checkNotNull(saved)))
        val restored =
            if (legacy) {
                val message =
                    build.cairn.contracts.EditChatMessage(
                        text = caption,
                        mode = "queue",
                        provider = "",
                        model = "",
                        reasoning = "",
                        plan = false,
                        speed = "",
                        attachmentIds = listOf("image"),
                    )
                val key = "$CREATED//${wireJson.encodeToString(message)}/null/false"
                assertTrue(sensitiveText.containsMatchIn(key))
                ComposerState(
                    snapshot.draft(page).copy(submissionKey = key, submissionMovedKey = key)
                )
            } else snapshot
        assertEquals(caption, restored.text)
        assertFalse(restored.draft(page).submissionKey.contains("password="))
        assertFalse(restored.draft(page).submissionMovedKey.contains("password="))
        assertEquals(sentIds().first(), restored.submissionId)
        assertEquals(!pauseCreation, restored.attachments.single().uploadAttempted)
        restored.persist(vm, context.draftKey, vm.draftScope, page)
        assertTrue(restored.attachments.single().uploadAttempted)
        answer = { _, _ -> null }
        open = true
        restored.sendAndWait(context)
        assertEquals(1, sent)
        assertEquals(if (context.chatId == null) 1 else 0, posts("/chats").size)
        assertTrue(sentIds().size >= 2)
        assertEquals(1, sentIds().distinct().size)
        assertTrue(
            calls
                .filter { it.first == "PUT" }
                .all { it.second == "/chats/$CREATED/attachments/image" }
        )
        for (post in posts("/chats/$CREATED/messages")) {
            assertEquals(caption, post.getValue("text").jsonPrimitive.content)
            assertEquals(
                "image",
                post.getValue("attachmentIds").jsonArray.single().jsonPrimitive.content,
            )
        }
    }

    @Test
    fun `a successful upload clears the restored composer and its retained snapshot`() =
        rotateBeforeAccepted(edit = false)

    @Test
    fun `a successful upload preserves edits made on the restored page`() =
        rotateBeforeAccepted(edit = true)

    private fun rotateBeforeAccepted(edit: Boolean) {
        val sentImage = image("sent-image").copy(visualRole = VisualRole.Capture)
        val later = if (edit) listOf(image("later")) else emptyList()
        val caption = "Capture"
        val nextText = if (edit) "Next message" else ""
        val original = composer(caption, listOf(sentImage))
        val pending = CountDownLatch(1)
        val resume = CountDownLatch(1)
        answer = { method, _ ->
            if (method == "PUT") {
                pending.countDown()
                check(resume.await(20, TimeUnit.SECONDS))
            }
            null
        }
        original.persist(vm, CREATED, vm.draftScope, null)
        original.send(vm, context(CREATED), "queue", false)
        val saver = ComposerState.saver(null)
        val restored =
            try {
                until { pending.count == 0L }
                open = false
                val saved = with(saver) { SaverScope { true }.save(original) }
                val page = checkNotNull(saver.restore(checkNotNull(saved)))
                assertTrue(page.submissionId.isNotBlank())
                if (edit) {
                    page.field.setTextAndPlaceCursorAtEnd(nextText)
                    page.attachments = page.attachments + later
                }
                page.persist(vm, CREATED, vm.draftScope, null)
                page
            } finally {
                resume.countDown()
            }
        until { !vm.state.value.busy }
        assertEquals(1, sent)
        assertFalse(java.io.File(checkNotNull(sentImage.localPath)).exists())
        fun assertRemaining(draft: ChatDraft) {
            assertEquals(nextText, draft.text)
            assertEquals(later, draft.attachments)
            assertEquals("", draft.submissionId)
        }
        assertRemaining(vm.chatDrafts.getValue(CREATED))
        // A send event may race the first persistence effect after acknowledgement.
        val late = ComposerState(restored.draft(null))
        late.send(vm, context(CREATED), "queue", false)
        assertFalse(vm.state.value.busy)
        assertRemaining(late.draft(null))
        restored.persist(vm, CREATED, vm.draftScope, null)
        assertRemaining(restored.draft(null))
        assertRemaining(vm.chatDrafts.getValue(CREATED))
        assertEquals(
            caption,
            posts("/chats/$CREATED/messages").single().getValue("text").jsonPrimitive.content,
        )
        if (edit) {
            assertTrue(java.io.File(checkNotNull(later.single().localPath)).exists())
            open = true
            restored.sendAndWait(context(CREATED))
            assertEquals(2, sentIds().distinct().size)
            assertEquals(
                listOf("sent-image", "later"),
                calls.filter { it.first == "PUT" }.map { it.second.substringAfterLast('/') },
            )
        }
    }

    private fun image(id: String) =
        staged(id).copy(attachment = file(id).copy(kind = "image", mediaType = "image/png"))

    @Test
    fun `only images whose upload began are locked after a failure`() {
        val pages = listOf(image("one"), image("two"))
        val original = composer(files = pages)
        answer = { _, path -> if (path == "/chats") refusal(503) else null }
        original.sendAndWait(context(null))
        assertEquals(pages, original.imagesForAnnotation(null))
        answer = { method, _ -> if (method == "PUT") refusal(503) else null }
        original.sendAndWait(context(null))
        assertEquals(listOf(pages.last()), original.imagesForAnnotation(null))
        val reopened = ComposerState(vm.chatDrafts.getValue(KEY))
        assertEquals(listOf(pages.last()), reopened.imagesForAnnotation(null))
    }

    @Test
    fun `a stale page cannot unlock an image attempted after the first PUT`() {
        val original = composer(files = listOf(image("one"), image("two")))
        val pending = CountDownLatch(1)
        val resume = CountDownLatch(1)
        answer = { method, path ->
            if (method == "PUT" && path.endsWith("/one")) {
                pending.countDown()
                check(resume.await(20, TimeUnit.SECONDS))
            }
            if (method == "PUT" && path.endsWith("/two")) refusal(503) else null
        }
        original.persist(vm, CREATED, vm.draftScope, null)
        original.send(vm, context(CREATED), "queue", false)
        val stale =
            try {
                until { pending.count == 0L }
                open = false
                val snapshot = ComposerState(vm.chatDrafts.getValue(CREATED))
                assertEquals("two", snapshot.imagesForAnnotation(null).single().attachment.id)
                snapshot
            } finally {
                resume.countDown()
            }
        until { !vm.state.value.busy }
        stale.persist(vm, CREATED, vm.draftScope, null)
        assertTrue(stale.imagesForAnnotation(null).isEmpty())
        assertTrue(vm.chatDrafts.getValue(CREATED).attachments.all { it.uploadAttempted })
    }

    @Test
    fun `a failed text submission leaves fresh images open for masking`() {
        val composer = composer()
        answer = { _, path -> if (path.endsWith("/messages")) refusal(503) else null }
        composer.sendAndWait(context(null))
        assertTrue(composer.submissionId.isNotBlank())

        val fresh =
            staged("fresh")
                .copy(attachment = file("fresh").copy(kind = "image", mediaType = "image/png"))
        val attempted = fresh.copy(uploadAttempted = true)
        val uploaded = fresh.copy(attachment = fresh.attachment.copy(chatId = CREATED))
        composer.attachments = listOf(attempted, uploaded, fresh)
        assertEquals(listOf(fresh), composer.imagesForAnnotation(null))
    }

    @Test
    fun `reopening a first message keeps its tools with and without typed text`() {
        val target = ConversationTarget("agent", "project")
        val voice = VoiceDraft("project", null, null, "draft", 5)
        vm.dictations.start(KEY, voice, "", { false }) { _, _ -> error("No audio") }
        val bitmap =
            android.graphics.Bitmap.createBitmap(2, 2, android.graphics.Bitmap.Config.ARGB_8888)
        val capture = VisualDraft(KEY, null, pinned = VisualFrame(bitmap))
        vm.visualDraft = capture
        vm.chatDrafts[KEY] = ChatDraft(text = "draft", target = target, page = PAGE)
        val other = newDraftKey()
        vm.chatDrafts[other] = ChatDraft(target = target)
        for (text in listOf("draft", "")) {
            vm.chatDrafts[KEY] = vm.chatDrafts.getValue(KEY).copy(text = text)
            val explicit = otherNewDrafts(vm.chatDrafts, other, vm::hasComposerTools).single()
            val implicit = checkNotNull(draftFor(vm.chatDrafts, target, vm::hasComposerTools))
            for (key in listOf(explicit.key, implicit)) {
                assertEquals(KEY, key)
                val old = vm.chatDrafts.getValue(key).page
                assertNotEquals(old, vm.claimDraftPage(key, "new page"))
                assertSame(voice, vm.dictations[KEY])
                assertSame(capture, vm.visualDraft)
            }
        }
        vm.chatDrafts.remove(KEY)
        vm.claimDraftPage(KEY, "replacement")
        assertNull(vm.dictations[KEY])
        assertNull(vm.visualDraft)
    }

    @Test
    fun `a comparison requires text alone and only acknowledges that text after rotation`() {
        val request =
            StartModelComparisonInput(
                agentId = MAIN_AGENT_ID,
                projectId = CREATED,
                candidates =
                    listOf(
                        ComparisonCandidate("alpha", "codex"),
                        ComparisonCandidate("beta", "claude"),
                    ),
                revision = "1".repeat(40),
                requestId = QUEUED,
                task = "Bonjour",
                tests = listOf("test"),
                maxConcurrentTasks = 1,
            )
        val original = composer(" Bonjour ").apply { project = CREATED }
        original.persist(vm, KEY, vm.draftScope, PAGE)
        fun blocked() {
            assertThrows(IllegalArgumentException::class.java) {
                original.reserveComparison(vm, KEY, request, open = true)
            }
            assertTrue(original.submissionId.isEmpty())
        }

        val voice = VoiceDraft(CREATED, null, null, original.text, 0)
        vm.dictations.start(KEY, voice, "", { false }) { _, _ -> error("No audio") }
        blocked()
        vm.dictations.cancel(KEY)

        val bitmap =
            android.graphics.Bitmap.createBitmap(2, 2, android.graphics.Bitmap.Config.ARGB_8888)
        val capture = VisualDraft(KEY, null, pinned = VisualFrame(bitmap))
        vm.visualDraft = capture
        blocked()
        vm.visualDraft = null
        val file = staged("new")
        original.attachments = listOf(file)
        blocked()
        original.attachments = emptyList()
        original.rejected = listOf(RejectedAttachment("id", "file", "text/plain", "invalid"))
        blocked()
        original.rejected = emptyList()

        val receipt = original.reserveComparison(vm, KEY, request, open = true)
        val rotated = ComposerState(vm.chatDrafts.getValue(KEY))
        assertEquals(receipt.id, rotated.submissionId)
        assertEquals(request, rotated.comparison)
        vm.visualDraft = capture
        assertThrows(IllegalArgumentException::class.java) {
            original.requireComparisonDraft(vm, KEY, request)
        }
        vm.visualDraft = null
        original.requireComparisonDraft(vm, KEY, request)

        rotated.field.setTextAndPlaceCursorAtEnd("Bonsoir")
        rotated.attachments = listOf(file)
        rotated.persist(vm, KEY, vm.draftScope, PAGE)
        vm.visualDraft = capture
        vm.draftSent(KEY, receipt, open = false)
        original.acknowledge(receipt)
        rotated.persist(vm, KEY, vm.draftScope, PAGE)

        assertTrue(original.isEmpty)
        assertNull(original.comparison)
        assertSame(capture, vm.visualDraft)
        for (draft in listOf(rotated.draft(PAGE), vm.chatDrafts.getValue(KEY))) {
            assertEquals("Bonsoir", draft.text)
            assertEquals(listOf(file), draft.attachments)
            assertNull(draft.comparison)
            assertTrue(draft.submissionId.isEmpty())
        }
    }

    @Test
    fun `a first message handoff retires voice review and pinned captures`() {
        val voice = VoiceDraft("", null, null, "draft", 5)
        vm.dictations.start(KEY, voice, "", { false }) { _, _ -> error("No audio") }
        val bitmap =
            android.graphics.Bitmap.createBitmap(2, 2, android.graphics.Bitmap.Config.ARGB_8888)
        vm.visualDraft = VisualDraft(KEY, null, pinned = VisualFrame(bitmap))
        val sent = ChatDraft(text = "draft", submissionId = "accepted")
        vm.chatDrafts[KEY] = sent
        vm.draftSent(KEY, DraftReceipt(sent), open = true)
        assertNull(vm.dictations[KEY])
        assertNull(vm.visualDraft)
    }

    @Test
    fun `a file that fails to upload says so and stops the message`() {
        val composer = composer(files = listOf(staged("one"), staged("two")))
        answer = { method, path ->
            if (method == "PUT" && path.endsWith("/two")) refusal(500) else null
        }

        composer.sendAndWait(context(null))

        assertEquals(setOf("two"), composer.uploadErrors.keys)
        assertTrue(composer.uploadProgress.isEmpty())
        assertEquals(emptyList<String>(), sentIds())
        assertEquals(CREATED, composer.attachments.first().attachment.chatId)

        answer = { _, _ -> null }
        composer.sendAndWait(context(null))

        // Only the failed one goes up again.
        assertEquals(
            listOf("one", "two", "two"),
            calls.filter { it.first == "PUT" }.map { it.second.substringAfterLast('/') },
        )
        assertEquals(1, sentIds().size)
    }

    private fun refusedBy(status: Int, reread: () -> MockResponse): ComposerState {
        val composer = composer()
        answer = { method, path ->
            when {
                method == "POST" && path.endsWith("/messages") -> refusal(status)
                method == "GET" && path == "/chats/$CREATED" -> reread()
                else -> null
            }
        }
        composer.sendAndWait(context(null))
        assertEquals("Bonjour", composer.text)
        return composer
    }

    @Test
    fun `a conversation gone meanwhile is replaced`() {
        fun replaced(status: Int, reread: () -> MockResponse) {
            val composer = refusedBy(status, reread)
            assertNull(composer.createdId)
            assertEquals("", composer.submissionId)
            val kept = vm.chatDrafts.getValue(KEY)
            assertNull(kept.created)
            assertEquals("", kept.submissionId)
        }
        replaced(404) { error("Not read after a 404") }
        assertEquals(0, calls.count { it.first == "GET" && it.second == "/chats/$CREATED" })
        replaced(409) { refusal(404) }
        replaced(409) {
            json(wireJson.encodeToString(Chat(id = CREATED, lifecycle = "deleted")))
        }
    }

    @Test
    fun `a returned message keeps its conversation but not its identifier`() {
        val composer =
            refusedBy(409) {
                val id = sentIds().last()
                json(
                    wireJson.encodeToString(
                        Chat(
                            id = CREATED,
                            lifecycle = "active",
                            messages =
                                listOf(
                                    ChatMessage(id = id, status = "cancelled", returnedTo = "me")
                                ),
                        )
                    )
                )
            }

        assertEquals(CREATED, composer.createdId)
        assertEquals("", composer.submissionId)
        assertEquals("", vm.chatDrafts.getValue(KEY).submissionId)
    }

    @Test
    fun `an unconfirmed message keeps its conversation and its identifier`() {
        val unread = refusedBy(409) { refusal(500) }
        assertEquals(CREATED, unread.createdId)
        assertEquals(sentIds().last(), unread.submissionId)

        val unconfirmed =
            refusedBy(409) {
                json(wireJson.encodeToString(Chat(id = CREATED, lifecycle = "active")))
            }
        assertEquals(CREATED, unconfirmed.createdId)
        assertEquals(sentIds().last(), unconfirmed.submissionId)
    }

    @Test
    fun `a message joins an idle conversation at once and resumes its queue`() {
        val composer = composer()

        composer.sendAndWait(context(CREATED, resumes = true))

        assertEquals(sentIds(), launched)
        assertEquals(
            listOf("false"),
            posts("/chats/$CREATED/pause").map { it.getValue("paused").jsonPrimitive.content },
        )
        assertEquals(emptyList<String>(), opened)
        assertTrue(vm.firstMessages.isEmpty())
    }

    @Test
    fun `a failed queue resume reports the failure without restoring an accepted image`() {
        val image = image("accepted-image")
        val composer = composer("Capture", listOf(image))
        answer = { _, path -> if (path.endsWith("/pause")) refusal(409) else null }
        composer.sendAndWait(context(CREATED, resumes = true))
        assertEquals(1, sent)
        assertEquals(sentIds().single(), composer.acceptedMessage)
        assertTrue(composer.isEmpty)
        assertEquals("", composer.submissionId)
        assertFalse(vm.chatDrafts.getValue(CREATED).kept)
        assertFalse(java.io.File(checkNotNull(image.localPath)).exists())
        assertFalse(vm.state.value.error.isNullOrBlank())
        assertTrue(vm.state.value.notice.orEmpty().contains("Message envoyé"))
        composer.field.setTextAndPlaceCursorAtEnd("Suite")
        composer.sendAndWait(context(CREATED))
        assertEquals(2, sentIds().distinct().size)
        assertEquals(1, calls.count { it.first == "PUT" })
        val last = posts("/chats/$CREATED/messages").last()
        assertTrue(last["attachmentIds"]?.jsonArray.isNullOrEmpty())
    }

    @Test
    fun `a held message waits without flying to the conversation`() {
        composer().sendAndWait(context(CREATED, held = true))

        assertEquals(1, sentIds().size)
        assertEquals(emptyList<String>(), launched)
    }

    @Test
    fun `an outdated plan approval starts over and keeps the draft`() {
        val composer = composer("Gardé")
        answer = { method, path ->
            if (method == "POST" && path.endsWith("/messages")) refusal(409) else null
        }

        composer.sendAndWait(
            context(CREATED),
            approval = PlanApproval(sourceId = "plan", revision = "3"),
        )

        assertEquals(1, planOutdated)
        assertEquals("", composer.submissionId)
        assertNull(composer.outgoing)
        assertEquals("Gardé", composer.text)
        assertEquals(0, sent)
    }

    @Test
    fun `editing a queued false positive allows fresh selective inclusion`() {
        val composer = composer("")
        val first = "ghp_0123456789abcdefghij"
        val second = "Bearer SyntheticFixture000"
        composer.edit(ChatMessage(id = QUEUED, text = "$first or $second"), "claude")
        val markers = hiddenMarker.findAll(composer.text).map { it.value }.toList()
        assertEquals(2, markers.distinct().size)
        assertFalse(composer.draft(null).toString().contains(first))
        assertFalse(composer.draft(null).toString().contains(second))
        composer.review.include(markers.last(), composer.text)
        composer.sendAndWait(context(CREATED))
        val edit = calls.single { it.second == "/chats/$CREATED/messages/$QUEUED" }
        val body = wireJson.parseToJsonElement(edit.third).jsonObject
        assertEquals("${markers.first()} or $second", body.getValue("text").jsonPrimitive.content)
        assertTrue(body.getValue("allowSensitiveText").jsonPrimitive.boolean)
    }

    @Test
    fun `an edited message shows no copy of itself while it is saved`() {
        val composer = composer("")
        composer.edit(
            ChatMessage(id = QUEUED, text = "Corrigé", provider = "", model = "opus"),
            agentProvider = "claude",
        )
        assertEquals("claude", composer.provider)
        assertEquals("opus", composer.model)

        composer.sendAndWait(context(CREATED))

        assertNull(composer.outgoing)
        assertEquals(emptyList<String>(), sentIds())
        assertTrue(calls.any { it.second == "/chats/$CREATED/messages/$QUEUED" })
        assertNull(composer.editing)
    }

    @Test
    fun `returned messages come back ahead of the draft with a new identifier`() {
        val composer =
            ComposerState(ChatDraft(text = "Suite", model = "haiku", submissionId = "lost"))

        composer.restore(
            listOf(ChatMessage(id = "lost", text = "Début", model = "opus", plan = true)),
            agentProvider = "claude",
        )

        assertEquals("Début\n\nSuite", composer.text)
        assertEquals("haiku", composer.model)
        assertTrue(composer.planning)
        assertEquals("", composer.submissionId)
    }

    @Test
    fun `returned messages sharing files keep a single attachment per id`() {
        val draft = staged("draft")
        val composer = composer(files = listOf(draft))
        val shared = file("shared")
        composer.restore(
            listOf(
                ChatMessage(id = "one", attachments = listOf(shared, file("draft"))),
                ChatMessage(id = "two", attachments = listOf(shared, file("other"))),
            ),
            agentProvider = "claude",
        )

        assertEquals(
            listOf(draft, DraftAttachment(shared), DraftAttachment(file("other"))),
            composer.attachments,
        )
    }

    @Test
    fun `a goal starts with its own turn and comes back as a command`() {
        val composer = composer("/goal Publier")
        val context = context(CREATED)
        composer.persist(vm, context.draftKey, vm.draftScope, null)
        composer.send(vm, context, "queue", plan = false, objective = "Publier")
        until { !vm.state.value.busy }

        val message = posts("/chats/$CREATED/messages").single()
        assertEquals("Publier", message["text"]!!.jsonPrimitive.content)
        assertTrue(message["goal"]!!.jsonPrimitive.boolean)
        assertEquals("", composer.text)

        val goal =
            build.cairn.contracts.ChatGoal(
                createdAt = 1,
                maxTurns = 50,
                objective = "Publier",
                status = "paused",
                turns = 0,
                updatedAt = 1,
            )
        val returned = ChatMessage(id = "goal", text = "Publier", status = "cancelled")
        composer.restore(listOf(returned), "claude", goal)
        assertEquals("/goal Publier", composer.text)

        // An edit under way keeps its text and becomes the command again.
        composer.edit(returned, "claude")
        composer.field.setTextAndPlaceCursorAtEnd("Publier demain")
        composer.keepReturnedEdit(returned, goal)
        assertNull(composer.editing)
        assertEquals("/goal Publier demain", composer.text)
    }

    @Test
    fun `a page restored after its process ended keeps everything a retry needs`() {
        val draft =
            ChatDraft(
                text = "Bonjour",
                model = "opus",
                reasoning = "high",
                attachments = listOf(DraftAttachment(file("one"), "/tmp/one")),
                editing = "queued",
                submissionId = "id",
                submissionKey = submissionFingerprint("key"),
                submissionProvider = "claude",
                submissionModel = "opus",
                submissionMovedKey = submissionFingerprint("moved"),
                provider = "claude",
                catalog = "codex",
                catalogAsked = true,
                rejected = listOf(RejectedAttachment("two", "two", "text/plain", "Trop lourd")),
                plan = true,
                speed = "fast",
                target = ConversationTarget("agent", "project"),
                page = PAGE,
                created = CREATED,
                agentProposed = true,
            )
        val composer = ComposerState(draft)
        composer.field.edit { selection = TextRange(3) }
        val saver = ComposerState.saver(null)

        val saved = with(saver) { SaverScope { true }.save(composer) }
        val restored = checkNotNull(saver.restore(checkNotNull(saved)))

        assertEquals(draft, restored.draft(PAGE))
        assertEquals(TextRange(3), restored.field.selection)
    }

    @Test
    fun `an existing conversation keeps no place to start, and another page's draft stays`() {
        val composer = composer()
        assertNull(composer.draft(page = null).target)

        composer.persist(vm, KEY, vm.draftScope, PAGE)
        composer.field.setTextAndPlaceCursorAtEnd("Ancienne page")
        composer.persist(vm, KEY, vm.draftScope, "another")

        assertEquals("Bonjour", vm.chatDrafts.getValue(KEY).text)
    }

    private companion object {
        const val CREATED = "7da5b743-0a48-5bb1-ae65-2edd832fe2ce"
        const val QUEUED = "4f0c7c1e-5b0e-4b55-9a57-0d8b7f4f2f11"
        const val KEY = "new:test"
        const val PAGE = "page"
    }
}
