package build.cairn.app.analytics

import build.cairn.contracts.ChatEvent
import build.cairn.contracts.ChatExecution
import build.cairn.contracts.ConversationExecution
import build.cairn.contracts.TimelineContent
import build.cairn.contracts.TimelineEntry
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PostHogClientTest {
    @Test
    fun correlatesLocalTurnsOnceWithoutSendingMessageOrChatData() {
        val server = MockWebServer()
        server.enqueue(MockResponse().setResponseCode(200))
        server.start()
        val http = OkHttpClient()
        val client = PostHogClient(deviceProperties = { emptyMap() })
        try {
            client.configure(server.url("/"), PostHogOptions(apiKey = "fixture"), http)
            val run =
                ConversationExecution(
                    chatId = "private-chat",
                    chatExecution = ChatExecution(messageId = "private-message"),
                    provider = "claude",
                    status = "running",
                )
            fun card(position: Long, content: TimelineContent) =
                TimelineEntry(
                    attempt = 0,
                    chatId = run.chatId,
                    content = content,
                    createdAt = 1000 + position * 500,
                    updatedAt = 3000,
                    id = "private-card",
                    position = position,
                    revision = position,
                    source = position,
                    turn = 1,
                )
            val cards =
                listOf(
                    card(
                        1,
                        TimelineContent.A(
                            emptyList(),
                            messageId = "private-message",
                            sentAt = 1000,
                            text = "private request",
                        ),
                    ),
                    card(
                        2,
                        TimelineContent.B(
                            itemId = "private-item",
                            state = "running",
                            text = "private response",
                        ),
                    ),
                )
            client.observeTurn(run, cards)
            client.turnSent(run.chatId, "private-message")
            client.observeTurn(run.copy(chatId = "other"), cards)
            val response = cards[1].content as TimelineContent.B
            val blank = cards[1].copy(updatedAt = 2000, content = response.copy(text = ""))
            client.observeTurn(run, listOf(cards[0], blank))
            val first = cards[1].copy(updatedAt = 2500, content = response.copy(text = "p"))
            client.observeTurn(run, listOf(cards[0], first))
            repeat(2) { client.observeTurn(run, cards) }
            repeat(2) { client.observeTurn(run.copy(status = "succeeded"), cards) }
            client.turnSent(run.chatId, "private-message")
            client.observeTurn(run.copy(status = "succeeded"), cards)

            val another = run.copy(chatExecution = ChatExecution(messageId = "another"))
            val request =
                card(
                    1,
                    TimelineContent.A(
                        emptyList(),
                        messageId = "another",
                        sentAt = 1000,
                        text = "private request",
                    ),
                )
            val error =
                TimelineContent.B(itemId = "error", state = "done", text = "private failure")
            client.turnSent(run.chatId, "another")
            client.observeTurn(another, listOf(request, card(2, error)))
            client.observeTurn(
                another.copy(status = "failed"),
                listOf(request, card(2, error.copy(echo = true))),
            )

            val plan =
                run.copy(status = "succeeded", chatExecution = ChatExecution(messageId = "plan"))
            val planRequest =
                card(
                    1,
                    TimelineContent.A(
                        emptyList(),
                        messageId = "plan",
                        sentAt = 1000,
                        text = "private request",
                    ),
                )
            fun proposal(id: Long, requestId: String, child: Boolean = false) =
                ChatEvent(
                    chatId = run.chatId,
                    id = id,
                    type = "item.completed",
                    createdAt = 1500 + id * 100,
                    text = "",
                    payload =
                        buildJsonObject {
                            putJsonObject("item") {
                                put("type", "proposed_plan")
                                put("request_id", requestId)
                                put("text", "private plan")
                                if (child) put("parent_id", "private-child")
                            }
                        },
                )
            val proposals =
                listOf(
                    proposal(1, "plan"),
                    proposal(2, "plan", true),
                    proposal(3, "other"),
                    proposal(4, "plan"),
                )
            client.turnSent(run.chatId, "plan")
            client.observeTurn(plan, listOf(planRequest), proposals)

            for (recent in listOf(false, true)) {
                val id = "retry-$recent"
                val retry = run.copy(chatExecution = ChatExecution(messageId = id))
                val original =
                    card(
                        1,
                        TimelineContent.A(
                            emptyList(),
                            messageId = id,
                            sentAt = 1000,
                            text = "private request",
                        ),
                    )
                client.turnSent(run.chatId, id)
                client.observeTurn(retry, listOf(original, card(2, error)))
                val prefix = listOf(original, card(2, error.copy(echo = true)))
                client.observeTurn(retry.copy(status = "queued"), prefix)
                val reply = card(3, response).copy(updatedAt = 5000)
                client.observeTurn(retry, prefix + reply)
                val history = if (recent) emptyList() else prefix
                client.observeTurn(
                    retry.copy(status = "succeeded"),
                    history + reply.copy(updatedAt = 30000),
                )
            }
            client.flushNow()

            val payload = server.takeRequest().body.readUtf8()
            assertFalse(payload.contains("private"))
            val batch = Json.parseToJsonElement(payload).jsonObject["batch"]!!.jsonArray
            assertEquals(9, batch.size)
            for (index in listOf(5, 7)) {
                assertEquals(
                    "4000",
                    batch[index]
                        .jsonObject["properties"]!!
                        .jsonObject["latency_ms"]!!
                        .jsonPrimitive
                        .content,
                )
            }
            assertEquals(
                "conversation_first_response_received",
                batch[0].jsonObject["event"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "1500",
                batch[0]
                    .jsonObject["properties"]!!
                    .jsonObject["latency_ms"]!!
                    .jsonPrimitive
                    .content,
            )
            assertEquals(
                "conversation_run_finished",
                batch[1].jsonObject["event"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "succeeded",
                batch[1].jsonObject["properties"]!!.jsonObject["status"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "failed",
                batch[2].jsonObject["properties"]!!.jsonObject["status"]!!.jsonPrimitive.content,
            )

            assertFalse(
                batch[2].jsonObject["properties"]!!.jsonObject["responded"]!!.jsonPrimitive.boolean
            )
            assertEquals(
                "900",
                batch[3]
                    .jsonObject["properties"]!!
                    .jsonObject["latency_ms"]!!
                    .jsonPrimitive
                    .content,
            )
            assertTrue(
                batch[4].jsonObject["properties"]!!.jsonObject["responded"]!!.jsonPrimitive.boolean
            )
            client.turnSent(run.chatId, "pending")
            client.setEnabled(false, recordChange = false)
            client.setEnabled(true, recordChange = false)
            client.observeTurn(
                run.copy(
                    status = "cancelled",
                    chatExecution = ChatExecution(messageId = "pending"),
                ),
                emptyList(),
            )
            client.flushNow()
            assertEquals(1, server.requestCount)
        } finally {
            client.close()
            http.dispatcher.executorService.shutdown()
            http.connectionPool.evictAll()
            server.shutdown()
        }
    }

    @Test
    fun normalizesRoutesWithoutLeakingIdsOrQueries() {
        assertEquals("fil", normalizeAndroidScreen("fil"))
        assertEquals(
            "chat",
            normalizeAndroidScreen("chat/550e8400-e29b-41d4-a716-446655440000?draft=1"),
        )
        assertEquals("chats", normalizeAndroidScreen("new-chat"))
        assertEquals("agent_detail", normalizeAndroidScreen("agents/secret-agent-id"))
        assertEquals("coding_agent_config", normalizeAndroidScreen("agents/a1/configuration/codex"))
        assertEquals(
            "coding_agent_config",
            normalizeAndroidScreen("coding-agent-configuration/codex"),
        )
        assertEquals("rule_editor", normalizeAndroidScreen("rules/r1/edit"))
        assertEquals("settings_account", normalizeAndroidScreen("account"))
        assertEquals("settings_account", normalizeAndroidScreen("settings/account"))
        assertEquals("settings_installation", normalizeAndroidScreen("installation"))
        assertEquals("settings_installation", normalizeAndroidScreen("settings/installation"))
        assertEquals("settings", normalizeAndroidScreen("settings/access"))
        assertEquals("settings", normalizeAndroidScreen("settings/app"))
        assertEquals("settings", normalizeAndroidScreen("settings/notifications"))
        assertEquals("settings", normalizeAndroidScreen("settings/appearance"))
        assertEquals("settings", normalizeAndroidScreen("settings/search"))
        assertEquals("sign_in", normalizeAndroidScreen("sign_in"))
        assertEquals("other", normalizeAndroidScreen(null))
    }

    @Test
    fun batchesEventsThroughFirstPartyProxyWithOriginHeaderAndRespectsOptOut() {
        val server = MockWebServer()
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"status":1}"""))
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"status":1}"""))
        server.start()
        val http = OkHttpClient()
        val client =
            PostHogClient(
                deviceProperties = {
                    mapOf(
                        "\$app_version" to "0.52.3",
                        "\$os" to "Android",
                        "\$os_version" to "16",
                    )
                },
                nowIso = { "2026-12-19T18:30:00Z" },
            )
        try {
            val origin = server.url("/")

            assertFalse(client.isConfigured)
            client.track("conversation_created", mapOf("coding_agent" to "claude"))
            client.flushNow()
            assertEquals(0, server.requestCount)

            client.configure(
                origin,
                PostHogOptions(
                    apiKey = "phc_android_test",
                    host = "/api/account/analytics/posthog",
                ),
                http,
            )
            assertTrue(client.isConfigured)
            client.setContext(installationRole = "owner", transportRoute = "direct")
            client.identify("acc-42", "android@example.test")
            client.track(
                "conversation_created",
                mapOf("coding_agent" to "claude", "plan_mode" to true),
            )
            client.trackScreen("chat/secret-uuid")
            client.flushNow()

            val request = server.takeRequest()
            assertEquals("/api/account/analytics/posthog/batch/", request.path)
            assertEquals(origin.toString().removeSuffix("/"), request.getHeader("Origin"))

            val body = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
            assertEquals("phc_android_test", body["api_key"]!!.jsonPrimitive.content)
            val batch = body["batch"]!!.jsonArray
            assertEquals(3, batch.size)

            val identify = batch[0].jsonObject
            assertEquals("\$identify", identify["event"]!!.jsonPrimitive.content)
            assertEquals("acc-42", identify["distinct_id"]!!.jsonPrimitive.content)
            assertEquals(
                "android@example.test",
                identify["properties"]!!
                    .jsonObject["\$set"]!!
                    .jsonObject["email"]!!
                    .jsonPrimitive
                    .content,
            )

            val created = batch[1].jsonObject
            assertEquals("conversation_created", created["event"]!!.jsonPrimitive.content)
            assertEquals(
                "android",
                created["properties"]!!.jsonObject["platform"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "owner",
                created["properties"]!!.jsonObject["installation_role"]!!.jsonPrimitive.content,
            )
            assertEquals(
                "direct",
                created["properties"]!!.jsonObject["transport_route"]!!.jsonPrimitive.content,
            )
            assertTrue(created["properties"]!!.jsonObject["plan_mode"]!!.jsonPrimitive.boolean)

            val screen = batch[2].jsonObject
            assertEquals("\$screen", screen["event"]!!.jsonPrimitive.content)
            assertEquals(
                "chat",
                screen["properties"]!!.jsonObject["\$screen_name"]!!.jsonPrimitive.content,
            )

            // Opting out disables further tracking.
            client.setEnabled(false, recordChange = false)
            assertFalse(client.enabled)
            client.track("agent_created", mapOf("coding_agent" to "codex"))
            client.flushNow()
            assertEquals(1, server.requestCount)

            client.reset()
            client.setEnabled(true, recordChange = false)
            client.track("theme_changed", mapOf("theme" to "dark"))
            client.flushNow()
            val afterReset = server.takeRequest()
            val resetBatch =
                Json.parseToJsonElement(afterReset.body.readUtf8()).jsonObject["batch"]!!.jsonArray
            assertEquals(1, resetBatch.size)
            assertFalse(resetBatch[0].jsonObject["distinct_id"]!!.jsonPrimitive.content == "acc-42")
            assertNull(resetBatch[0].jsonObject["properties"]!!.jsonObject["email"])
        } finally {
            client.close()
            http.dispatcher.executorService.shutdown()
            http.connectionPool.evictAll()
            server.shutdown()
        }
    }

    @Test
    fun preservesIdentityAcrossOptOutAndClearsBufferedEventsOnOptOut() {
        val server = MockWebServer()
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"status":1}"""))
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"status":1}"""))
        server.start()
        val http = OkHttpClient()
        val client =
            PostHogClient(
                deviceProperties = { emptyMap() },
                nowIso = { "2026-12-19T19:00:00Z" },
            )
        try {
            // Start opted out, identify before configure, then configure and re-enable.
            client.setEnabled(false, recordChange = false)
            client.identify("acc-99", "reopt@example.test")
            client.configure(
                server.url("/"),
                PostHogOptions(apiKey = "phc_reopt", host = "/api/account/analytics/posthog"),
                http,
            )
            client.flushNow()
            assertEquals(0, server.requestCount)

            client.setEnabled(true, recordChange = true)
            client.flushNow()
            val reoptRequest = server.takeRequest()
            val reoptBatch =
                Json.parseToJsonElement(reoptRequest.body.readUtf8())
                    .jsonObject["batch"]!!
                    .jsonArray
            assertEquals(2, reoptBatch.size)
            assertEquals("\$identify", reoptBatch[0].jsonObject["event"]!!.jsonPrimitive.content)
            assertEquals("acc-99", reoptBatch[0].jsonObject["distinct_id"]!!.jsonPrimitive.content)
            assertEquals(
                "analytics_preference_changed",
                reoptBatch[1].jsonObject["event"]!!.jsonPrimitive.content,
            )
            assertEquals("acc-99", reoptBatch[1].jsonObject["distinct_id"]!!.jsonPrimitive.content)

            // Buffer events, then opt out with recordChange=true: buffered events must be cleared.
            client.track("theme_changed", mapOf("theme" to "dark"))
            client.track("theme_changed", mapOf("theme" to "light"))
            client.setEnabled(false, recordChange = true)
            val optOutRequest = server.takeRequest()
            val optOutBatch =
                Json.parseToJsonElement(optOutRequest.body.readUtf8())
                    .jsonObject["batch"]!!
                    .jsonArray
            assertEquals(1, optOutBatch.size)
            assertEquals(
                "analytics_preference_changed",
                optOutBatch[0].jsonObject["event"]!!.jsonPrimitive.content,
            )
            assertEquals("acc-99", optOutBatch[0].jsonObject["distinct_id"]!!.jsonPrimitive.content)
            assertFalse(
                optOutBatch[0]
                    .jsonObject["properties"]!!
                    .jsonObject["enabled"]!!
                    .jsonPrimitive
                    .boolean
            )
        } finally {
            client.close()
            http.dispatcher.executorService.shutdown()
            http.connectionPool.evictAll()
            server.shutdown()
        }
    }

    @Test
    fun rotatesAnonymousIdWhenIdentifyingDifferentAccountWithoutPriorReset() {
        val server = MockWebServer()
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"status":1}"""))
        server.enqueue(MockResponse().setResponseCode(200).setBody("""{"status":1}"""))
        server.start()
        val http = OkHttpClient()
        val client =
            PostHogClient(
                deviceProperties = { emptyMap() },
                nowIso = { "2026-12-19T19:05:00Z" },
            )
        try {
            client.configure(
                server.url("/"),
                PostHogOptions(apiKey = "phc_switch", host = "/api/account/analytics/posthog"),
                http,
            )
            client.identify("acc-1", "one@example.test")
            client.flushNow()
            val firstIdentify =
                Json.parseToJsonElement(server.takeRequest().body.readUtf8())
                    .jsonObject["batch"]!!
                    .jsonArray[0]
                    .jsonObject
            val firstAnon =
                firstIdentify["properties"]!!
                    .jsonObject["\$anon_distinct_id"]!!
                    .jsonPrimitive
                    .content

            client.identify("acc-2", "two@example.test")
            client.flushNow()
            val secondIdentify =
                Json.parseToJsonElement(server.takeRequest().body.readUtf8())
                    .jsonObject["batch"]!!
                    .jsonArray[0]
                    .jsonObject
            val secondAnon =
                secondIdentify["properties"]!!
                    .jsonObject["\$anon_distinct_id"]!!
                    .jsonPrimitive
                    .content

            assertEquals("acc-2", secondIdentify["distinct_id"]!!.jsonPrimitive.content)
            assertFalse(firstAnon == secondAnon)
        } finally {
            client.close()
            http.dispatcher.executorService.shutdown()
            http.connectionPool.evictAll()
            server.shutdown()
        }
    }
}
