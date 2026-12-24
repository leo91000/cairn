package build.cairn.app.data

import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import java.util.UUID
import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.*

abstract class NativePushCases {
    open fun sessionVault(context: Context): SessionVault =
        object : SessionVault {
            private val values = mutableMapOf<String, String>()

            override fun read(origin: String) = values[origin]

            override fun write(origin: String, cookie: String?) {
                if (cookie == null) values.remove(origin) else values[origin] = cookie
            }
        }

    fun bothInstallationsNotifyButRemovedMembersAndLoggedOutDevicesDoNot() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.cancelAll()
        val account = UUID.randomUUID().toString()
        val first = UUID.randomUUID().toString()
        val second = UUID.randomUUID().toString()
        val accessible = java.util.concurrent.atomic.AtomicReference(listOf(first, second))
        val owner = java.util.concurrent.atomic.AtomicBoolean(false)
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        assertTrue(
                            request.getHeader("Cookie").orEmpty().contains("cairn_session=fixture")
                        )
                        // The content is out of reach: the notification stays generic.
                        if (request.path != "/api/account/session") {
                            assertTrue(request.path.orEmpty().contains("/api/chats/"))
                            return MockResponse().setResponseCode(503)
                        }
                        val installations =
                            accessible.get().joinToString(",") {
                                """{"id":"$it","name":"Installation","role":"${if (owner.get() && it == first) "owner" else "member"}","online":true}"""
                            }
                        return MockResponse()
                            .setBody(
                                """{"authenticated":true,"csrf":"csrf","account":{"id":"$account","email":"alice@example.test"},"installations":[$installations]}"""
                            )
                    }
                }
            server.start()
            val origin = server.url("/").toString()
            val vault = sessionVault(context)
            vault.write(origin, "cairn_session=fixture; Path=/; Max-Age=3600")
            val preferences = NotificationPreferences(context)
            preferences.setEnabled(true)
            val receiver = NativeNotificationReceiver(context, vault, origin)
            fun message(installation: String, suffix: Char) =
                mapOf(
                    "accountId" to account,
                    "installationId" to installation,
                    "chatId" to UUID.randomUUID().toString(),
                    "questionId" to suffix.toString().repeat(64),
                    "title" to "PRIVATE TEXT MUST NOT APPEAR",
                )
            assertTrue(receiver.receive(message(first, 'a')))
            assertTrue(receiver.receive(message(second, 'b')))
            awaitNotificationCount(manager, 2)
            assertEquals(2, deliveredNotifications(manager).size)
            deliveredNotifications(manager).forEach {
                assertEquals(
                    "Cairn attend votre réponse",
                    it.notification.extras.getString("android.title"),
                )
                assertFalse(it.notification.extras.toString().contains("PRIVATE TEXT"))
            }
            val alert =
                message(first, 'e').minus("questionId") +
                    ("alertId" to UUID.randomUUID().toString())
            assertFalse(receiver.receive(alert))
            owner.set(true)
            assertTrue(receiver.receive(alert))
            awaitNotificationCount(manager, 3)
            accessible.set(listOf(first))
            assertFalse(receiver.receive(message(second, 'c')))
            assertEquals(3, deliveredNotifications(manager).size)
            vault.write(origin, null)
            assertFalse(receiver.receive(message(first, 'd')))
            assertEquals(3, deliveredNotifications(manager).size)
            preferences.setEnabled(false)
        }
        manager.cancelAll()
    }

    fun ruleBudgetAlertsReachTheirCreatorWithoutAConversation() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.cancelAll()
        val account = UUID.randomUUID().toString()
        val installation = UUID.randomUUID().toString()
        val rule = UUID.randomUUID().toString()
        val creator = java.util.concurrent.atomic.AtomicReference(account)
        val exhausted = java.util.concurrent.atomic.AtomicBoolean(true)
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        assertTrue(
                            request.getHeader("Cookie").orEmpty().contains("cairn_session=fixture")
                        )
                        return when (request.path) {
                            "/api/account/session" ->
                                MockResponse()
                                    .setBody(
                                        """{"authenticated":true,"csrf":"csrf","account":{"id":"$account","email":"creator@example.test"},"installations":[{"id":"$installation","name":"Installation","role":"member","online":true}]}"""
                                    )
                            "/api/installations/$installation/api/hook-rules/$rule" ->
                                MockResponse()
                                    .setBody(
                                        """{"creatorAccountId":"${creator.get()}","blocks":${if (exhausted.get()) """[{"kind":"budgetExhausted"}]""" else "[]"}}"""
                                    )
                            else -> MockResponse().setResponseCode(404)
                        }
                    }
                }
            server.start()
            val origin = server.url("/").toString()
            val vault = sessionVault(context)
            vault.write(origin, "cairn_session=fixture; Path=/; Max-Age=3600")
            val preferences = NotificationPreferences(context)
            preferences.setEnabled(true)
            val receiver = NativeNotificationReceiver(context, vault, origin)
            fun message() =
                mapOf(
                    "accountId" to account,
                    "installationId" to installation,
                    "ruleId" to rule,
                    "alertId" to UUID.randomUUID().toString(),
                    "title" to "UNTRUSTED TEXT",
                )
            assertTrue(receiver.receive(message()))
            awaitNotificationCount(manager, 1)
            assertEquals(
                "Une règle a atteint sa limite horaire",
                deliveredNotifications(manager)
                    .single()
                    .notification
                    .extras
                    .getString("android.title"),
            )
            assertFalse(
                deliveredNotifications(manager)
                    .single()
                    .notification
                    .extras
                    .toString()
                    .contains("UNTRUSTED TEXT")
            )
            creator.set(UUID.randomUUID().toString())
            assertFalse(receiver.receive(message()))
            creator.set(account)
            exhausted.set(false)
            assertFalse(receiver.receive(message()))
            preferences.setEnabled(false)
        }
        manager.cancelAll()
    }

    /** Reads its content from Cairn, tells each event once, and to whoever asked for the work. */
    fun chatNotificationsSayWhatHappenedAndOfferAnAnswer() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.cancelAll()
        val account = UUID.randomUUID().toString()
        val installation = UUID.randomUUID().toString()
        val chat = UUID.randomUUID().toString()
        val question = "a".repeat(64)
        val detail = java.util.concurrent.atomic.AtomicReference("")
        fun chat(rest: String) =
            """{"id":"$chat","agentName":"Marius","title":"Site vitrine",$rest}"""
        fun asked(status: String, options: String = "", secret: Boolean = false) =
            chat(
                """"questions":[{"id":"$question","chatId":"$chat","blocking":true,"status":"$status","fields":[{"id":"color","title":"Quelle **couleur** ?","secret":$secret,"options":[$options]}]}]"""
            )
        fun ended(finishedAt: Long, rest: String, unread: Boolean = true) =
            chat(
                """"unread":$unread,"readAt":$finishedAt,"execution":{"chatId":"$chat","finishedAt":$finishedAt,$rest}"""
            )
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest) =
                        when (request.path) {
                            "/api/account/session" ->
                                MockResponse()
                                    .setBody(
                                        """{"authenticated":true,"csrf":"csrf","account":{"id":"$account","email":"alice@example.test"},"installations":[{"id":"$installation","name":"Installation","role":"member","online":true}]}"""
                                    )
                            "/api/installations/$installation/api/chats/$chat" ->
                                if (detail.get().isEmpty()) MockResponse().setResponseCode(404)
                                else if (detail.get() == "unavailable")
                                    MockResponse().setResponseCode(503)
                                else MockResponse().setBody(detail.get())
                            else -> MockResponse().setResponseCode(500)
                        }
                }
            server.start()
            val origin = server.url("/").toString()
            val vault = sessionVault(context)
            vault.write(origin, "cairn_session=fixture; Path=/; Max-Age=3600")
            val preferences = NotificationPreferences(context)
            preferences.setEnabled(true)
            val receiver = NativeNotificationReceiver(context, vault, origin)
            val base =
                mapOf("accountId" to account, "installationId" to installation, "chatId" to chat)
            val asks = base + ("questionId" to question)
            fun ends(turn: String, endedAt: Long) =
                base +
                    mapOf(
                        "turnId" to UUID.randomUUID().toString(),
                        "turn" to turn,
                        "turnEndedAt" to "$endedAt",
                    )
            suspend fun shown(id: Int, text: String): Notification {
                kotlinx.coroutines.withTimeoutOrNull(5000) {
                    while (
                        manager.activeNotifications.none {
                            it.id == id && it.notification.said("android.text") == text
                        }
                    ) kotlinx.coroutines.delay(25)
                }
                val found = manager.activeNotifications.single { it.id == id }.notification
                assertEquals("Marius · Site vitrine", found.said("android.title"))
                assertEquals(text, found.said("android.text"))
                // The lock screen says neither who nor what.
                val locked = checkNotNull(found.publicVersion)
                assertFalse(locked.extras.toString().contains("Marius"))
                assertFalse(locked.extras.toString().contains(text))
                return found
            }

            // Answered before the push arrived, or in a conversation deleted since.
            detail.set(asked("answered"))
            assertFalse(receiver.receive(asks))
            detail.set("")
            assertFalse(receiver.receive(asks))

            detail.set(
                asked("pending", """{"id":"red","label":"Rouge"},{"id":"blue","label":"Bleu"}""")
            )
            build.cairn.app.system.OpenConversation.chatId = chat
            assertFalse(receiver.receive(asks))
            build.cairn.app.system.OpenConversation.chatId = null
            assertTrue(receiver.receive(asks))
            assertEquals(
                listOf("Rouge", "Bleu", "Autre réponse"),
                shown(1, "Quelle couleur ?").actions.map { it.title.toString() },
            )
            assertFalse("the same question is told once", receiver.receive(asks))

            detail.set(
                ended(
                    10,
                    """"status":"succeeded","summary":"## Fini\n\nLa **page** est en ligne."""",
                )
            )
            assertTrue(receiver.receive(ends("finished", 10)))
            shown(3, "Fini\nLa page est en ligne.")
            assertFalse("the same end is told once", receiver.receive(ends("finished", 10)))
            // Nor does a second push that cannot be read replace its text.
            detail.set("unavailable")
            assertFalse(receiver.receive(ends("finished", 10)))
            shown(3, "Fini\nLa page est en ligne.")
            // Said finished, then its environment could not be put away.
            detail.set(ended(10, """"status":"failed","error":"Disque absent""""))
            assertTrue(receiver.receive(ends("failed", 10)))
            shown(3, "Arrêt sur une erreur : Disque absent")
            detail.set(ended(20, """"status":"failed","error":"Quota atteint""""))
            assertTrue(receiver.receive(ends("failed", 20)))
            shown(3, "Arrêt sur une erreur : Quota atteint")
            detail.set(
                ended(
                    30,
                    """"status":"succeeded","outcome":{"status":"blocked","reason":"Il manque un accès"}""",
                )
            )
            assertTrue(receiver.receive(ends("blocked", 30)))
            shown(3, "Bloqué : Il manque un accès")

            // The next turn could not start: the execution is still the previous one.
            detail.set(
                chat(
                    """"unread":true,"readAt":40,"paused":true,"error":"Compte déconnecté","execution":{"chatId":"$chat","finishedAt":30,"status":"succeeded"}"""
                )
            )
            assertTrue(receiver.receive(ends("failed", 40)))
            shown(3, "Arrêt sur une erreur : Compte déconnecté")

            // Late pushes: read on another device, working again, then after another turn, which
            // has its own.
            detail.set(ended(50, """"status":"succeeded"""", unread = false))
            assertFalse(receiver.receive(ends("finished", 50)))
            detail.set(ended(50, """"status":"running""""))
            assertFalse(receiver.receive(ends("finished", 50)))
            detail.set(ended(60, """"status":"failed","error":"Panne""""))
            assertFalse(receiver.receive(ends("finished", 50)))
            assertTrue(receiver.receive(ends("failed", 60)))
            shown(3, "Arrêt sur une erreur : Panne")

            // Written again, while the next turn has yet to start.
            detail.set(
                ended(
                        70,
                        """"status":"succeeded"""",
                    )
                    .dropLast(1) +
                    ""","messages":[{"id":"next","text":"Encore","status":"queued"}]}"""
            )
            assertFalse(receiver.receive(ends("finished", 70)))

            // Compacting hides the reply for a while: its end is still told, without its text.
            detail.set(
                chat(
                    """"unread":false,"execution":{"chatId":"$chat","status":"running","chatExecution":{"messageId":"compact","operation":"compact","previous":{"finishedAt":80,"outcome":null,"summary":"Fini"}}}"""
                )
            )
            assertFalse("another turn's", receiver.receive(ends("finished", 75)))
            assertTrue(receiver.receive(ends("finished", 80)))
            assertEquals(
                "Un agent a terminé",
                manager.activeNotifications
                    .single { it.id == 3 }
                    .notification
                    .said("android.title"),
            )

            assertFalse(receiver.receive(ends("unknown", 90)))
            assertFalse(receiver.receive(ends("finished", 90) - "turnEndedAt"))
            assertFalse(receiver.receive(asks + ("turn" to "finished")))
            assertFalse(receiver.receive(base + ("turnId" to UUID.randomUUID().toString())))
            preferences.setEnabled(false)
        }
        manager.cancelAll()
    }

    private fun Notification.said(key: String) = extras.getCharSequence(key)?.toString()

    // Android may add a group summary after the third message; it is not another delivery.
    private fun deliveredNotifications(manager: NotificationManager) =
        manager.activeNotifications.filter {
            it.notification.flags and Notification.FLAG_GROUP_SUMMARY == 0
        }

    private suspend fun awaitNotificationCount(manager: NotificationManager, expected: Int) {
        try {
            kotlinx.coroutines.withTimeout(5000) {
                while (deliveredNotifications(manager).size != expected) kotlinx.coroutines.delay(
                    25
                )
            }
        } catch (timeout: kotlinx.coroutines.TimeoutCancellationException) {
            val observed =
                manager.activeNotifications.map {
                    "id=${it.id}, flags=${it.notification.flags}, channel=${it.notification.channelId}"
                }
            throw AssertionError("Expected $expected notifications; observed $observed", timeout)
        }
    }
}
