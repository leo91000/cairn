package build.cairn.app.data

import android.content.Context
import android.os.Bundle
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.WorkManagerTestInitHelper
import build.cairn.app.QueuedWork
import com.google.firebase.messaging.RemoteMessage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [32])
class CairnMessagingServiceTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val work = QueuedWork(context)

    @Before
    fun initializeWork() {
        work.install()
    }

    @After fun closeWork() = WorkManagerTestInitHelper.closeWorkDatabase()

    private fun receive(vararg data: Pair<String, String>) =
        Robolectric.buildService(CairnMessagingService::class.java)
            .create()
            .get()
            .onMessageReceived(
                RemoteMessage(
                    Bundle().apply { data.forEach { (name, value) -> putString(name, value) } }
                )
            )

    private fun queued() =
        work.release(NativeMessageWorker::class.java).map { input ->
            assertTrue(System.currentTimeMillis() - input.getLong("receivedAt", 0) in 0..60_000)
            input.keyValueMap - "receivedAt"
        }

    /** The names `data_payload` in `crates/beacon/src/fcm.rs` gives them. */
    @Test
    fun `every identifier Beacon sends reaches the work that shows the notification`() {
        val turn =
            arrayOf(
                "accountId" to "account",
                "installationId" to "installation",
                "chatId" to "chat",
                "turnId" to "alert",
                "turn" to "finished",
                "turnEndedAt" to "10",
            )
        receive(*turn, "title" to "private", "body" to "private body")
        assertEquals(listOf(mapOf(*turn)), queued())

        for (kind in listOf("questionId", "alertId", "ruleId")) {
            val alert =
                arrayOf(
                    "accountId" to "account",
                    "installationId" to "installation",
                    "chatId" to "chat",
                    kind to "one",
                )
            receive(*alert)
            assertEquals(listOf(mapOf(*alert)), queued())
        }
    }

    @Test
    fun `a message delivered twice is one notification`() {
        repeat(2) { receive("chatId" to "chat", "questionId" to "one") }
        receive("chatId" to "chat", "questionId" to "two")
        val questions = queued().map { it["questionId"] }
        assertEquals(2, questions.size)
        assertEquals(setOf("one", "two"), questions.toSet())
        assertEquals(emptyList<Any>(), queued())
    }
}
