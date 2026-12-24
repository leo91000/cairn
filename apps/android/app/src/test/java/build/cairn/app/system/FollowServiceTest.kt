package build.cairn.app.system

import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ServiceController
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class FollowServiceTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val chat = UUID.randomUUID().toString()

    private var signedIn = "account"
    private var sessionFailures = 0

    private fun card(text: String) =
        """{"id":"message:1:a","chatId":"$chat","position":1,"revision":2,"source":2,"turn":1,"attempt":0,"createdAt":1,"updatedAt":2,"content":{"kind":"agentMessage","itemId":"a","text":"$text","state":"done"}}"""

    /** A card too large for the stream, fetched on its own. */
    private val largeContent
        get() = buildJsonObject {
            val data = card("Une longue réponse")
            put("chatId", chat)
            put("data", data)
            put("encoding", "utf-8")
            put("entryId", "message:1:a")
            put("format", "json")
            put("offset", 0)
            put("sha256", "a".repeat(64))
            put("totalBytes", data.toByteArray().size)
        }
            .toString()

    private fun frame(status: String, question: String = "") =
        "id: 1\nevent: batch\ndata: " +
            """{"events":[],"reset":false,"more":false,"history":"h","state":{"execution":{"chatId":"$chat","status":"$status","startedAt":5,"finishedAt":9,"summary":"Page en ligne"},"chat":{"id":"$chat","agentName":"Marius","title":"Site","questions":[$question]}}}""" +
            "\n\n"

    private fun shown(id: Int) = manager.activeNotifications.find { it.id == id }?.notification

    private fun until(done: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(20)
        while (!done() && System.nanoTime() < deadline) {
            shadowOf(context.mainLooper).idleFor(50, TimeUnit.MILLISECONDS)
            Thread.sleep(10)
        }
        assertTrue("Shown: ${manager.activeNotifications.map { it.id }}", done())
    }

    private fun follow(
        answers: List<MockResponse>,
        mayAnswer: Boolean = true,
        body: (ServiceController<FollowService>) -> Unit,
    ) {
        MockWebServer().use { server ->
            val remaining = java.util.concurrent.ConcurrentLinkedQueue(answers)
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        if (request.path == "/api/account/session")
                            return if (sessionFailures-- > 0) MockResponse().setResponseCode(503)
                            else
                                MockResponse()
                                    .setBody(
                                        """{"authenticated":true,"csrf":"token","account":{"id":"$signedIn","email":"alice@example.test"},"installations":[]}"""
                                    )
                        if (request.path!!.endsWith("/chats/$chat/timeline-content")) {
                            // As the relay does for any request that is not a read.
                            if (request.getHeader("X-CSRF-Token") != "token")
                                return MockResponse().setResponseCode(403)
                            return MockResponse().setBody(largeContent)
                        }
                        assertTrue(request.path!!.contains("/chats/$chat/stream"))
                        return remaining.poll() ?: MockResponse().setResponseCode(503)
                    }
                }
            server.start()
            val intent =
                Intent(context, FollowService::class.java)
                    .putExtra("origin", server.url("/").toString())
                    .putExtra("account", "account")
                    .putExtra("installation", "installation")
                    .putExtra("chat", chat)
                    .putExtra("title", "Marius · Site")
                    .putExtra("mayAnswer", mayAnswer)
            val service = Robolectric.buildService(FollowService::class.java, intent)
            service.create().startCommand(0, 1)
            try {
                body(service)
            } finally {
                service.destroy()
            }
            assertNull(FollowService.followed.value)
        }
    }

    private fun stream(vararg frames: String) =
        MockResponse()
            .setHeader("Content-Type", "text/event-stream")
            .setBody(frames.joinToString(""))

    private val question =
        """{"id":"${"a".repeat(64)}","chatId":"$chat","blocking":true,"status":"pending","fields":[{"id":"f","title":"Quelle couleur ?"}]}"""

    @Test
    fun `it shows the work, its question, then its end`() =
        follow(
            listOf(
                stream(frame("running")),
                stream(frame("running", question)),
                stream(frame("succeeded")),
            )
        ) { service ->
            assertEquals(chat, FollowService.followed.value)
            assertNotNull(
                "Android requires it at once",
                shadowOf(service.get()).lastForegroundNotification,
            )
            until { shown(4)?.extras?.getCharSequence("android.text") == "Marius réfléchit" }
            assertEquals(
                "Un agent travaille",
                shown(4)!!.publicVersion.extras.getString("android.title"),
            )
            until { shown(QUESTION_NOTIFICATION) != null }
            assertEquals("Répondre", shown(QUESTION_NOTIFICATION)!!.actions.single().title)
            until { shown(TURN_NOTIFICATION) != null }
            assertEquals(
                "Page en ligne",
                shown(TURN_NOTIFICATION)!!.extras.getCharSequence("android.text").toString(),
            )
            until { shadowOf(service.get()).isStoppedBySelf }
            // A later start must not be stopped with it.
            assertEquals(1, shadowOf(service.get()).stopSelfId)
            assertNull(FollowService.followed.value)
        }

    @Test
    fun `a compaction does not announce the reply it brings back`() {
        fun compaction(status: String) =
            frame(status)
                .replace(
                    "\"startedAt\":5",
                    "\"startedAt\":5,\"chatExecution\":{\"messageId\":\"c\",\"operation\":\"compact\"}",
                )
        follow(listOf(stream(compaction("running")), stream(compaction("succeeded")))) {
            until { shadowOf(it.get()).isStoppedBySelf }
            assertNull(shown(TURN_NOTIFICATION))
        }
        follow(listOf(stream(compaction("running")), stream(compaction("failed")))) {
            until { shown(TURN_NOTIFICATION) != null }
        }
    }

    @Test
    fun `it follows a conversation whose latest reply is too large for the stream`() {
        // Reading who is signed in can take several tries.
        sessionFailures = 1
        val large =
            frame("running")
                .replace(
                    "\"events\":[]",
                    "\"events\":[],\"largeEntries\":[{\"snapshot\":${card("")}}]",
                )
        follow(listOf(stream(large), stream(frame("succeeded")))) {
            until { shown(4)?.extras?.getCharSequence("android.text") == "Marius travaille" }
            until { shown(TURN_NOTIFICATION) != null }
        }
    }

    @Test
    fun `it stops for someone else's session`() {
        signedIn = "another"
        follow(listOf(stream(frame("failed")))) {
            until { shadowOf(it.get()).isStoppedBySelf }
            assertNull(shown(TURN_NOTIFICATION))
        }
    }

    @Test
    fun `a blocked turn that also waits is announced`() {
        val blocked =
            waiting.replace(
                "\"summary\"",
                "\"outcome\":{\"status\":\"blocked\",\"reason\":\"Il manque un accès\"},\"summary\"",
            )
        follow(listOf(stream(frame("running")), stream(blocked))) {
            until { shown(TURN_NOTIFICATION) != null }
            assertEquals(
                "Bloqué : Il manque un accès",
                shown(TURN_NOTIFICATION)!!.extras.getCharSequence("android.text").toString(),
            )
        }
    }

    private val waiting
        get() =
            frame("succeeded")
                .replace(
                    "\"title\":\"Site\"",
                    "\"title\":\"Site\",\"wakeup\":{\"id\":\"w\",\"reason\":\"Attente\",\"seconds\":60,\"createdAt\":0,\"wakeAt\":${System.currentTimeMillis() + 60_000},\"messageId\":null}",
                )

    @Test
    fun `a wait someone calls off does not announce the turn before it`() {
        follow(listOf(stream(waiting), stream(frame("succeeded")))) {
            until { shown(4)?.extras?.getString("android.text")?.startsWith("Reprise") == true }
            until { shadowOf(it.get()).isStoppedBySelf }
            assertNull(shown(TURN_NOTIFICATION))
        }
        // It resumed, then ended.
        val ended = frame("succeeded").replace("\"finishedAt\":9", "\"finishedAt\":20")
        follow(listOf(stream(waiting), stream(ended))) {
            until { shown(TURN_NOTIFICATION) != null }
        }
    }

    @Test
    fun `someone who may only read is told of a question without a way to answer`() =
        follow(
            // Each question is told once: not the one of the other test.
            listOf(stream(frame("running", question.replace("a".repeat(64), "b".repeat(64))))),
            mayAnswer = false,
        ) {
            until { shown(QUESTION_NOTIFICATION) != null }
            assertNull(shown(QUESTION_NOTIFICATION)!!.actions)
        }

    @Test
    fun `a question still open from before does not hide the end`() {
        val open =
            question
                .replace("a".repeat(64), "c".repeat(64))
                .replace("{\"id\":\"c", "{\"createdAt\":8,\"id\":\"c")
        // Each end is told once: not the one of the other test.
        val ended =
            frame("succeeded", open)
                .replace(
                    "\"finishedAt\":9",
                    "\"finishedAt\":10,\"turnStartedAt\":9",
                )
        follow(listOf(stream(frame("running", open)), stream(ended))) {
            until { shown(TURN_NOTIFICATION) != null }
            assertNotNull(shown(QUESTION_NOTIFICATION))
        }
    }

    @Test
    fun `access removed meanwhile ends it without a word`() =
        follow(listOf(stream(frame("running")), MockResponse().setResponseCode(403))) { service ->
            until { shadowOf(service.get()).isStoppedBySelf }
            assertNull(shown(TURN_NOTIFICATION))
        }

    @Test
    fun `the person stops it from the notification`() =
        follow(listOf(stream(frame("running")))) { service ->
            until { shown(4)?.extras?.getCharSequence("android.text") == "Marius réfléchit" }
            val stop = shadowOf(shown(4)!!.actions.single().actionIntent).savedIntent
            service.withIntent(stop).startCommand(0, 2)
            assertTrue(shadowOf(service.get()).isStoppedBySelf)
            assertNull(FollowService.followed.value)
        }
}
