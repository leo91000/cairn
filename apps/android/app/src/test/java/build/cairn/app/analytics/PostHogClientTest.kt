package build.cairn.app.analytics

import build.cairn.contracts.ChatExecution
import build.cairn.contracts.ConversationExecution
import build.cairn.contracts.TurnTiming
import build.cairn.contracts.UpdateGithubLinksInput
import java.util.concurrent.TimeUnit
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PostHogClientTest {
    private fun withClient(
        replies: Int = 2,
        responseBody: String = """{"status":1}""",
        deviceProperties: () -> Map<String, Any> = { emptyMap() },
        nowIso: () -> String = { java.time.Instant.now().toString() },
        test: (PostHogClient, MockWebServer, OkHttpClient) -> Unit,
    ) {
        MockWebServer().use { server ->
            repeat(replies) {
                server.enqueue(MockResponse().setResponseCode(200).setBody(responseBody))
            }
            server.start()
            val http = OkHttpClient()
            val client = PostHogClient(deviceProperties = deviceProperties, nowIso = nowIso)
            try {
                test(client, server, http)
            } finally {
                client.close()
                http.dispatcher.executorService.shutdown()
                http.connectionPool.evictAll()
            }
        }
    }

    private fun MockWebServer.awaitRequest() =
        checkNotNull(takeRequest(5, TimeUnit.SECONDS)) {
            "Timed out waiting for an analytics batch"
        }

    @Test
    fun correlatesLocalTurnsOnceWithoutSendingMessageOrChatData() {
        withClient(replies = 1, responseBody = "") { client, server, http ->
            client.configure(server.url("/"), PostHogOptions(apiKey = "fixture"), http)
            val run =
                ConversationExecution(
                    chatId = "private-chat",
                    chatExecution = ChatExecution(messageId = "private-message"),
                    provider = "claude",
                    status = "running",
                )
            val timing =
                TurnTiming(
                    queueMs = 2000,
                    firstActivityMs = 3000,
                    firstTextMs = 8000,
                    executionMs = 1198000,
                    totalMs = 1200000,
                )
            val done = run.copy(status = "succeeded", turnTiming = timing)
            client.observeTurn(done)
            client.turnSent(run.chatId, "private-message")
            client.observeTurn(done.copy(chatId = "other"))
            client.observeTurn(run)
            client.observeTurn(run.copy(status = "cancelled"), moving = true)
            client.observeTurn(done)
            client.turnSent(run.chatId, "private-message")
            client.observeTurn(done)

            client.turnSent(run.chatId, "old")
            client.observeTurn(
                run.copy(status = "succeeded", chatExecution = ChatExecution(messageId = "old"))
            )
            client.turnSent(run.chatId, "failed")
            client.observeTurn(
                done.copy(
                    status = "failed",
                    chatExecution = ChatExecution(messageId = "failed"),
                    turnTiming = timing.copy(firstTextMs = null),
                )
            )
            client.turnSent(run.chatId, "invalid")
            client.observeTurn(
                done.copy(
                    chatExecution = ChatExecution(messageId = "invalid"),
                    turnTiming = timing.copy(firstTextMs = Long.MAX_VALUE),
                )
            )
            client.flushNow()

            val payload = server.awaitRequest().body.readUtf8()
            assertFalse(payload.contains("private"))
            val batch = Json.parseToJsonElement(payload).jsonObject["batch"]!!.jsonArray
            fun property(index: Int, key: String) =
                batch[index].jsonObject["properties"]!!.jsonObject[key]?.jsonPrimitive?.content
            assertEquals(5, batch.size)
            assertEquals("unavailable", property(4, "timing_source"))
            assertNull(property(4, "first_text_ms"))
            assertEquals(
                "conversation_first_response_received",
                batch[0].jsonObject["event"]!!.jsonPrimitive.content,
            )
            assertEquals("10000", property(0, "latency_ms"))
            assertEquals("server", property(0, "timing_source"))
            assertEquals(
                "conversation_run_finished",
                batch[1].jsonObject["event"]!!.jsonPrimitive.content,
            )
            assertEquals("server", property(1, "timing_source"))
            assertEquals("2000", property(1, "queue_ms"))
            assertEquals("3000", property(1, "first_activity_ms"))
            assertEquals("8000", property(1, "first_text_ms"))
            assertEquals("1198000", property(1, "execution_ms"))
            assertEquals("1200000", property(1, "total_ms"))
            assertEquals("true", property(1, "responded"))
            assertEquals("unavailable", property(2, "timing_source"))
            assertNull(property(2, "responded"))
            assertNull(property(2, "first_text_ms"))
            assertEquals("false", property(3, "responded"))
            assertNull(property(3, "first_text_ms"))

            client.turnSent(run.chatId, "pending")
            client.setEnabled(false, recordChange = false)
            client.setEnabled(true, recordChange = false)
            client.observeTurn(done.copy(chatExecution = ChatExecution(messageId = "pending")))
            client.flushNow()
            assertEquals(1, server.requestCount)
        }
    }

    @Test
    fun githubLinkAnalyticsRespectOptOutAndExcludeTargetsAndEventNames() {
        withClient(replies = 1) { client, server, http ->
            client.configure(server.url("/"), PostHogOptions(apiKey = "fixture"), http)
            val input =
                UpdateGithubLinksInput(
                    chatId = "2a8c541e-da31-5626-abc9-62a7fb054a7b",
                    projectId = "private-project",
                    kind = "pull",
                    number = 2147483647,
                    action = "wait",
                    events = listOf("comments", "reviews"),
                    headSha = "a".repeat(40),
                )
            client.githubLinkUpdated(input, true)
            client.flushNow()
            val payload = server.awaitRequest().body.readUtf8()
            for (sensitive in
                listOf(
                    input.chatId,
                    input.projectId,
                    input.number.toString(),
                    input.headSha!!,
                    "comments",
                    "reviews",
                )) assertFalse(payload.contains(sensitive))
            val event =
                Json.parseToJsonElement(payload).jsonObject["batch"]!!.jsonArray.single().jsonObject
            assertEquals("github_link_updated", event["event"]!!.jsonPrimitive.content)
            assertEquals(
                "2",
                event["properties"]!!.jsonObject["event_count"]!!.jsonPrimitive.content,
            )
            client.setEnabled(false, recordChange = false)
            client.githubLinkUpdated(input, false)
            client.flushNow()
            assertEquals(1, server.requestCount)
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
        withClient(
            deviceProperties = {
                mapOf(
                    "\$app_version" to "0.52.3",
                    "\$os" to "Android",
                    "\$os_version" to "16",
                )
            },
            nowIso = { "2026-12-19T18:30:00Z" },
        ) { client, server, http ->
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

            val request = server.awaitRequest()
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
            val afterReset = server.awaitRequest()
            val resetBatch =
                Json.parseToJsonElement(afterReset.body.readUtf8()).jsonObject["batch"]!!.jsonArray
            assertEquals(1, resetBatch.size)
            assertFalse(resetBatch[0].jsonObject["distinct_id"]!!.jsonPrimitive.content == "acc-42")
            assertNull(resetBatch[0].jsonObject["properties"]!!.jsonObject["email"])
        }
    }

    @Test
    fun preservesIdentityAcrossOptOutAndClearsBufferedEventsOnOptOut() {
        withClient(nowIso = { "2026-12-19T19:00:00Z" }) { client, server, http ->
            // Start opted out, identify before configure, then configure and re-enable.
            client.setEnabled(false, recordChange = false)
            client.identify("acc-99", "reopt@example.test")
            client.configure(
                server.url("/"),
                PostHogOptions(apiKey = "phc_reopt", host = "/api/account/analytics/posthog"),
                http,
            )
            client.comparisonStarted(maxConcurrentTasks = 1, testCount = 2)
            client.comparisonChosen()
            client.flushNow()
            assertEquals(0, server.requestCount)

            client.setEnabled(true, recordChange = true)
            client.flushNow()
            val reoptRequest = server.awaitRequest()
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
            val optOutRequest = server.awaitRequest()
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
        }
    }

    @Test
    fun rotatesAnonymousIdWhenIdentifyingDifferentAccountWithoutPriorReset() {
        withClient(nowIso = { "2026-12-19T19:05:00Z" }) { client, server, http ->
            client.configure(
                server.url("/"),
                PostHogOptions(apiKey = "phc_switch", host = "/api/account/analytics/posthog"),
                http,
            )
            client.identify("acc-1", "one@example.test")
            client.flushNow()
            val firstIdentify =
                Json.parseToJsonElement(server.awaitRequest().body.readUtf8())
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
                Json.parseToJsonElement(server.awaitRequest().body.readUtf8())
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
        }
    }
}
