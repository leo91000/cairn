package build.cairn.app.ui

import build.cairn.app.data.ChatEvent
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ConversationRetentionTest : ConversationRetentionCases() {
    @Test
    fun expirationAppearsOnceAtItsFirstStatusAndStaysAfterResumption() {
        fun status(id: Long, at: Long) =
            ChatEvent(
                id = id,
                createdAt = id,
                type = "status",
                text = "",
                timeline = true,
                payload = buildJsonObject { put("environmentExpiredAt", at) },
            )

        val events = listOf(status(1, 1), status(2, 1), status(3, 3))
        val current =
            timelineEntries(
                events,
                chat = true,
                environmentExpired = true,
                environmentExpiredAt = 3,
            )
        assertEquals(listOf("expiration:1", "expiration:3"), current.map { it.key })
        assertEquals(
            listOf(EnvironmentExpiration(1, false), EnvironmentExpiration(3, true)),
            current.map { it.expiration },
        )

        val resumed = timelineEntries(events, chat = true, environmentExpiredAt = 3)
        assertEquals(current.map { it.key }, resumed.map { it.key })
        assertEquals(
            listOf(EnvironmentExpiration(1, false), EnvironmentExpiration(3, false)),
            resumed.map { it.expiration },
        )

        val withoutRun = timelineEntries(emptyList(), chat = true, environmentExpired = true)
        assertEquals(EnvironmentExpiration(null, true), withoutRun.single().expiration)
    }
}
