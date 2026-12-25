package build.cairn.app.system

import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.os.Bundle
import androidx.core.app.RemoteInput
import androidx.test.core.app.ApplicationProvider
import androidx.work.ListenableWorker
import androidx.work.WorkManager
import androidx.work.WorkerFactory
import androidx.work.WorkerParameters
import androidx.work.testing.TestListenableWorkerBuilder
import androidx.work.testing.WorkManagerTestInitHelper
import androidx.work.workDataOf
import build.cairn.app.QueuedWork
import build.cairn.app.data.ChatQuestion
import build.cairn.app.data.QuestionField
import build.cairn.app.data.QuestionOption
import build.cairn.app.data.SessionVault
import build.cairn.app.data.dataStore
import build.cairn.app.data.nativeRegistrationRevisionKey
import java.util.UUID
import javax.crypto.spec.SecretKeySpec
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [32])
class QuestionReplyTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val cipher = DeviceCipher { SecretKeySpec(ByteArray(32) { 7 }, "AES") }
    private val work = QueuedWork(context)
    private val question = "a".repeat(64)
    private val account = UUID.randomUUID().toString()
    private val installation = UUID.randomUUID().toString()
    private val chat = UUID.randomUUID().toString()

    @Before
    fun initializeWork() {
        manager.cancelAll()
        work.install()
    }

    @After fun closeWork() = WorkManagerTestInitHelper.closeWorkDatabase()

    private fun address(origin: String = "https://cairn.example/") =
        ChatAddress(origin, account, installation, chat)

    private fun asked(vararg fields: QuestionField) =
        ChatQuestion(
            blocking = true,
            chatId = chat,
            fields = fields.toList(),
            id = question,
            status = "pending",
        )

    private fun field(options: Int = 0, mode: String = "single", secret: Boolean = false) =
        QuestionField(
            id = "field",
            title = "Laquelle ?",
            mode = mode,
            secret = secret,
            options = List(options) { QuestionOption(id = "o$it", label = "Choix $it") },
        )

    private fun labels(question: ChatQuestion) =
        questionActions(context, address(), question).map { it.title.toString() }

    @Test
    fun `short choices are buttons and the rest is typed`() {
        assertEquals(listOf("Répondre"), labels(asked(field())))
        assertEquals(listOf("Choix 0", "Choix 1", "Autre réponse"), labels(asked(field(2))))
        assertEquals(listOf("Choix 0", "Choix 1", "Choix 2"), labels(asked(field(3))))
        assertEquals(listOf("Répondre"), labels(asked(field(4))))
        assertEquals(listOf("Répondre"), labels(asked(field(2, mode = "multiple"))))
        assertTrue(
            questionActions(context, address(), asked(field(2))).all { it.isAuthenticationRequired }
        )
    }

    @Test
    fun `private, multiple and settled questions are answered in the conversation`() {
        assertEquals(emptyList<String>(), labels(asked(field(secret = true))))
        assertEquals(emptyList<String>(), labels(asked(field(), field().copy(id = "other"))))
        assertEquals(emptyList<String>(), labels(asked(field()).copy(status = "answered")))
    }

    @Test
    fun `a typed answer waits encrypted and a blank one is not sent`() {
        val action = questionActions(context, address(), asked(field())).single()
        val intent = shadowOf(action.actionIntent).savedIntent
        fun typed(text: String) =
            Intent(intent).also {
                RemoteInput.addResultsToIntent(
                    checkNotNull(action.remoteInputs),
                    it,
                    Bundle().apply { putCharSequence("reply", text) },
                )
            }
        fun waiting() =
            WorkManager.getInstance(context)
                .getWorkInfosForUniqueWork("cairn-question-reply-$question")
                .get()
        QuestionReplyReceiver().receive(context, typed("  "), cipher)
        assertTrue(waiting().isEmpty())

        QuestionReplyReceiver().receive(context, typed("long ".repeat(3000)), cipher)
        assertTrue(waiting().isEmpty())
        assertTrue(checkNotNull(shownText()).contains("Vous aviez écrit : long long"))

        QuestionReplyReceiver().receive(context, typed("Rouge vif"), cipher)
        assertEquals(1, waiting().size)
        assertEquals("Envoi de votre réponse…", shownText())
        val database = context.getDatabasePath("androidx.work.workdb").parentFile!!
        database
            .walk()
            .filter { it.isFile }
            .forEach { assertFalse(it.readText(Charsets.ISO_8859_1).contains("Rouge vif")) }

        val sealed = cipher.sealText("Rouge vif", question)
        assertEquals("Rouge vif", cipher.openText(sealed, question))
        assertThrows(Exception::class.java) { cipher.openText(sealed, "b".repeat(64)) }

        cancelQuestionReplies(context)
        assertTrue(waiting().all { it.state.isFinished })
    }

    private fun shownText() =
        manager.activeNotifications
            .single()
            .notification
            .extras
            .getCharSequence("android.text")
            .toString()

    private fun exchange(
        status: Int,
        signedIn: String = account,
        lastAttempt: Boolean = false,
        option: String? = null,
        text: String = "Rouge",
        measured: Boolean = false,
    ) =
        beacon(status, signedIn, measured) { address, reply ->
            reply(address).send(question, "field", ANSWER, option, text, lastAttempt)
        }

    /** Runs [answer] against a Beacon that answers [status], and returns what it received. */
    private fun <T> beacon(
        status: Int,
        signedIn: String = account,
        measured: Boolean = false,
        answer: suspend (ChatAddress, (ChatAddress) -> QuestionReply) -> T,
    ): Pair<T, List<RecordedRequest>> {
        val answers = mutableListOf<RecordedRequest>()
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        if (request.path == "/api/account/session")
                            return MockResponse()
                                .setBody(
                                    """{"authenticated":true,"csrf":"token","account":{"id":"$signedIn","email":"alice@example.test"},"installations":[{"id":"$installation","name":"Installation","role":"member","online":true}]${if (measured) ""","posthog":{"apiKey":"key"}""" else ""}}"""
                                )
                        answers += request
                        return if (status == 200)
                            MockResponse()
                                .setBody(
                                    """{"id":"$question","chatId":"$chat","blocking":true,"status":"answered","fields":[]}"""
                                )
                        else MockResponse().setResponseCode(status).setBody("""{"error":"Refus"}""")
                    }
                }
            server.start()
            val origin = server.url("/").toString()
            val vault =
                object : SessionVault {
                    override fun read(origin: String) =
                        "cairn_session=fixture; Path=/; Max-Age=3600"

                    override fun write(origin: String, cookie: String?) = Unit
                }
            val settled = runBlocking {
                answer(address(origin)) { QuestionReply(context, it, vault, origin) }
            }
            return settled to answers
        }
    }

    @Test
    fun `an answer is sent with its own identity and confirmed`() {
        val (settled, requests) = exchange(200, option = "o1", text = "")
        assertTrue(settled)
        val request = requests.single()
        assertEquals("token", request.getHeader("X-CSRF-Token"))
        assertTrue(request.path!!.contains("/installations/$installation/"))
        assertEquals(
            Json.parseToJsonElement(
                """{"id":"$ANSWER","answers":{"field":{"comment":"","selected":["o1"]}}}"""
            ),
            Json.parseToJsonElement(request.body.readUtf8()),
        )
        assertEquals("Réponse envoyée", shownText())
    }

    /** Taps [action] and runs the work it queued, after [attempt] failed runs. */
    private fun reply(
        status: Int,
        typed: String? = null,
        attempt: Int = 0,
    ) =
        beacon(status) { address, sender ->
            val action =
                questionActions(context, address, asked(field(if (typed == null) 2 else 0))).first()
            val intent = Intent(shadowOf(action.actionIntent).savedIntent)
            if (typed != null)
                RemoteInput.addResultsToIntent(
                    checkNotNull(action.remoteInputs),
                    intent,
                    Bundle().apply { putCharSequence("reply", typed) },
                )
            QuestionReplyReceiver().receive(context, intent, cipher)
            val queued = work.release(QuestionReplyWorker::class.java).single()
            TestListenableWorkerBuilder<QuestionReplyWorker>(context, queued)
                .setRunAttemptCount(attempt)
                .setWorkerFactory(
                    object : WorkerFactory() {
                        override fun createWorker(
                            appContext: Context,
                            workerClassName: String,
                            workerParameters: WorkerParameters,
                        ) = QuestionReplyWorker(appContext, workerParameters, cipher, sender)
                    }
                )
                .build()
                .doWork()
        }

    @Test
    fun `a tapped choice and a typed answer both reach the question they were asked for`() {
        val (chosen, choice) = reply(200)
        assertEquals(ListenableWorker.Result.success(), chosen)
        val body = Json.parseToJsonElement(choice.single().body.readUtf8()).jsonObject
        assertEquals(
            Json.parseToJsonElement("""{"field":{"comment":"","selected":["o0"]}}"""),
            body["answers"],
        )
        UUID.fromString(body.getValue("id").jsonPrimitive.content)
        assertTrue(choice.single().path!!.contains(chat))
        assertTrue(choice.single().path!!.contains(question))

        val typed = reply(200, typed = "Rouge vif").second.single().body.readUtf8()
        assertEquals(
            Json.parseToJsonElement("""{"field":{"comment":"Rouge vif","selected":[]}}"""),
            Json.parseToJsonElement(typed).jsonObject["answers"],
        )
        assertEquals("Réponse envoyée", shownText())
    }

    @Test
    fun `the sixth failed attempt is the last`() {
        assertEquals(ListenableWorker.Result.retry(), reply(503, attempt = 4).first)
        assertEquals("Envoi de votre réponse…", shownText())
        assertEquals(ListenableWorker.Result.success(), reply(503, attempt = 5).first)
        assertTrue(shownText().startsWith("Votre réponse n’a pas été envoyée."))
    }

    @Test
    fun `an answer this device can no longer read says so instead of trying again`() = runBlocking {
        // Built the way WorkManager does it.
        val worker =
            TestListenableWorkerBuilder<QuestionReplyWorker>(
                    context,
                    workDataOf(
                        "origin" to "https://cairn.example/",
                        "account" to account,
                        "installation" to installation,
                        "chat" to chat,
                        "question" to question,
                        "field" to "field",
                        "answer" to ANSWER,
                        "text" to "unreadable",
                    ),
                )
                .build()
        assertEquals(ListenableWorker.Result.success(), worker.doWork())
        assertTrue(shownText().startsWith("Votre réponse n’a pas été envoyée."))
    }

    @Test
    fun `an answer is measured although nothing opened the app, unless the person refused`() {
        val preferences = build.cairn.app.data.Preferences(context)
        fun events() =
            exchange(200, measured = true)
                .second
                .filter { it.path!!.contains("/analytics/") }
                .joinToString("") { it.body.readUtf8() }
        try {
            build.cairn.app.analytics.Analytics.client.close()
            val sent = events()
            assertTrue(sent.contains("conversation_question_answered"))
            assertTrue(sent.contains("notification"))
            assertFalse(sent.contains("Rouge") || sent.contains(chat))

            build.cairn.app.analytics.Analytics.client.close()
            runBlocking { preferences.setAnalyticsEnabled(false) }
            build.cairn.app.analytics.Analytics.setEnabled(true, recordChange = false)
            assertTrue(
                "the answer itself says so",
                exchange(200, measured = true).second.all {
                    it.getHeader("X-Cairn-Analytics-Opt-Out") == "1"
                },
            )
            build.cairn.app.analytics.Analytics.client.close()
            assertEquals("", events())
        } finally {
            runBlocking { preferences.setAnalyticsEnabled(true) }
            build.cairn.app.analytics.Analytics.setEnabled(true, recordChange = false)
            build.cairn.app.analytics.Analytics.client.close()
        }
    }

    @Test
    fun `a lost connection tries again and a refusal keeps the typed text in sight`() {
        assertFalse(exchange(503).first)
        assertTrue(manager.activeNotifications.isEmpty())
        assertTrue(exchange(503, lastAttempt = true).first)
        assertTrue(shownText().startsWith("Votre réponse n’a pas été envoyée."))
        assertTrue(shownText().endsWith("Vous aviez écrit : Rouge"))

        // Opening the conversation to answer there keeps it, until its text is copied.
        clearChatNotifications(context, chat)
        val copy = manager.activeNotifications.single().notification.actions.single()
        assertEquals("Copier le texte", copy.title)
        QuestionReplyReceiver().onReceive(context, shadowOf(copy.actionIntent).savedIntent)
        assertTrue(manager.activeNotifications.isEmpty())
        val clipboard = context.getSystemService(android.content.ClipboardManager::class.java)
        assertEquals("Rouge", clipboard.primaryClip!!.getItemAt(0).text)

        assertTrue(exchange(409).first)
        assertTrue(shownText().startsWith("Cette question n’attend plus de réponse."))
    }

    @Test
    fun `turning pushes off keeps an unsent answer and opening Cairn keeps everything`() =
        runBlocking {
            val asking =
                build.cairn.app.data.Chat(
                    id = chat,
                    agentId = UUID.randomUUID().toString(),
                    questions = listOf(asked(field()).copy(id = "b".repeat(64))),
                )
            assertTrue(ChatNotifier(context, address()).question("b".repeat(64), asking))
            showReply(context, address(), question, "Vous aviez écrit : Rouge", unsent = "Rouge")
            build.cairn.app.data.schedule(context, false)
            assertEquals(2, manager.activeNotifications.size)
            val preferences = build.cairn.app.data.NotificationPreferences(context)
            // Beacon refused this device's registration.
            val revision = context.dataStore.data.first()[nativeRegistrationRevisionKey]
            preferences.requireNativeReenrollment(revision)
            assertEquals("Vous aviez écrit : Rouge", shownText())
            preferences.setEnabled(false)
            assertEquals("Vous aviez écrit : Rouge", shownText())
        }

    @Test
    fun `settling one question leaves another in place`() = runBlocking {
        val other = "b".repeat(64)
        val asking =
            build.cairn.app.data.Chat(
                id = chat,
                agentId = UUID.randomUUID().toString(),
                questions = listOf(asked(field()).copy(id = other)),
            )
        assertTrue(ChatNotifier(context, address()).question(other, asking))
        showReply(context, address(), question, "Réponse envoyée", fades = true)
        assertEquals(
            setOf("Laquelle ?", "Réponse envoyée"),
            manager.activeNotifications
                .map { it.notification.extras.getCharSequence("android.text").toString() }
                .toSet(),
        )
    }

    @Test
    @Config(sdk = [30])
    fun `a locked phone cannot answer where Android does not ask to unlock`() {
        val keyguard = context.getSystemService(android.app.KeyguardManager::class.java)
        val option = questionActions(context, address(), asked(field(2))).first()
        val intent = shadowOf(option.actionIntent).savedIntent
        shadowOf(keyguard).setIsDeviceLocked(true)
        QuestionReplyReceiver().receive(context, intent, cipher)
        assertTrue(manager.activeNotifications.isEmpty())
        shadowOf(keyguard).setIsDeviceLocked(false)
        QuestionReplyReceiver().receive(context, intent, cipher)
        assertEquals("Envoi de votre réponse…", shownText())
    }

    @Test
    fun `another account never sends it`() {
        val (settled, requests) = exchange(200, signedIn = UUID.randomUUID().toString())
        assertTrue(settled)
        assertTrue(requests.isEmpty())
    }

    private companion object {
        const val ANSWER = "bafde3d2-6ef8-4327-8126-e969faea8098"
    }
}
