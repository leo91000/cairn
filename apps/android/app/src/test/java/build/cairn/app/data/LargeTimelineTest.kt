package build.cairn.app.data

import build.cairn.contracts.ChatContentOutput
import build.cairn.contracts.LargeTimelineReference
import build.cairn.contracts.ReadLargeTimelineInput
import build.cairn.contracts.TimelineContent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.encodeToString
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class LargeTimelineTest {
    private fun content(json: String, entryId: String? = null, eventId: Long? = null) =
        ChatContentOutput(
            chatId = "chat",
            data = json,
            encoding = "utf-8",
            entryId = entryId,
            eventId = eventId,
            format = "json",
            nextOffset = null,
            offset = 0,
            sha256 = "a".repeat(64),
            totalBytes = json.toByteArray(Charsets.UTF_8).size.toLong(),
        )

    private fun MockWebServer.enqueueContent(content: ChatContentOutput) {
        enqueue(MockResponse().setBody(wireJson.encodeToString(content)))
    }

    private fun MockWebServer.enqueueChunks(content: ChatContentOutput): Long {
        val split = content.data.indexOf("🦊")
        val first = content.data.substring(0, split)
        val second = content.data.substring(split)
        val next = first.toByteArray(Charsets.UTF_8).size.toLong()
        enqueueContent(content.copy(data = first, nextOffset = next))
        enqueueContent(content.copy(data = second, offset = next))
        return next
    }

    @Test
    fun `older stream baselines do not corrupt a newer fetched card`() {
        fun card(revision: Long, text: String): TimelineCard =
            wireJson.decodeFromString(
                """{"id":"message:1:a","chatId":"chat","position":1,"revision":$revision,"source":$revision,"turn":1,"attempt":0,"createdAt":1,"updatedAt":$revision,"content":{"kind":"agentMessage","itemId":"a","text":"$text","state":"running"}}"""
            )
        val accumulator = LiveAccumulator()
        accumulator.append(
            emptyList(),
            listOf(build.cairn.contracts.TimelineChange.A(card(5, "latest"))),
        )
        accumulator.append(
            emptyList(),
            listOf(build.cairn.contracts.TimelineChange.A(card(3, "old"))),
        )
        accumulator.append(
            emptyList(),
            listOf(build.cairn.contracts.TimelineChange.B("message:1:a", 4, 4, " suffix", 4)),
        )
        val shown = accumulator.entries.single()
        assertEquals(5L, shown.revision)
        assertEquals("latest", (shown.content as TimelineContent.B).text)
    }

    @Test
    fun `loads utf8 chunks before returning the card`() = runTest {
        val json =
            """{"id":"message:1:é","chatId":"chat","position":1,"revision":2,"source":2,"turn":1,"attempt":0,"createdAt":1,"updatedAt":2,"content":{"kind":"agentMessage","itemId":"é","text":"🦊 résultat","state":"done"}}"""
        val cardContent = content(json, entryId = "message:1:é")
        MockWebServer().use { server ->
            val next = server.enqueueChunks(cardContent)
            val api = CairnApi(server.url("/"), MemoryVault())
            val shell =
                wireJson.decodeFromString<TimelineCard>(
                    json.replace("🦊 résultat", "").replace("\"itemId\":\"é\"", "\"itemId\":\"\"")
                )
            val preview = LargeTimelineReference(shell)
            val card = api.readLargeTimeline("/chats/chat/stream", listOf(preview)).single()
            assertEquals("🦊 résultat", (card.content as TimelineContent.B).text)
            val firstRequest =
                wireJson.decodeFromString<ReadLargeTimelineInput>(
                    server.takeRequest().body.readUtf8()
                )
            assertEquals(0L, firstRequest.offset)
            val secondRequest =
                wireJson.decodeFromString<ReadLargeTimelineInput>(
                    server.takeRequest().body.readUtf8()
                )
            assertEquals(next, secondRequest.offset)
            assertEquals(cardContent.sha256, secondRequest.sha256)
        }
    }

    @Test
    fun `proposal chunks preserve parent and completion identity before cursor application`() =
        runTest {
            val event =
                wireJson.decodeFromString<ChatEvent>(
                    """{"id":8,"chatId":"chat","createdAt":1,"type":"item.completed","text":"🦊 approach","payload":{"item":{"id":"p","type":"proposed_plan","text":"🦊 approach"},"parent_tool_use_id":"child","request_id":"request"}}"""
                )
            val eventContent = content(wireJson.encodeToString(event), eventId = event.id)
            MockWebServer().use { server ->
                server.enqueueChunks(eventContent)
                val api = CairnApi(server.url("/"), MemoryVault())
                val preview =
                    event.copy(
                        text = "",
                        payload =
                            kotlinx.serialization.json.buildJsonObject {
                                put(
                                    "_cairnEventContent",
                                    kotlinx.serialization.json.JsonPrimitive(true),
                                )
                            },
                    )
                assertEquals(
                    listOf(event),
                    api.readLargeEvents("/chats/chat/stream", listOf(preview)),
                )
                assertEquals("/api/chats/chat/event-content", server.takeRequest().path)
                val request =
                    wireJson.parseToJsonElement(server.takeRequest().body.readUtf8()).toString()
                assertTrue(request.contains("\"sha256\":\"${eventContent.sha256}\""))

                // A valid final event must still fail if the declared length requires more data.
                server.enqueueContent(eventContent.copy(totalBytes = eventContent.totalBytes + 1))
                val failure = runCatching {
                    api.readLargeEvents("/chats/chat/stream", listOf(preview))
                }
                    .exceptionOrNull()
                assertTrue(failure is IllegalArgumentException)
            }
        }
}
