package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.lifecycle.ViewModelStore
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleLimits
import build.cairn.contracts.HookRuleTrigger
import build.cairn.contracts.RuleCatalogAgent
import build.cairn.contracts.RuleCatalogLimits
import build.cairn.contracts.RuleCatalogTool
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

abstract class RulesCreationCases {
    @get:Rule val compose = createComposeRule()

    @Test
    fun completionStopsAtLineBreaks() {
        val code = "await cairn.sto"
        assertEquals("sto", completionPrefix(code, code.length))
        for (ending in listOf("\n", "\r\n")) {
            val nextLine = code + ending
            assertNull(completionPrefix(nextLine, nextLine.length))
        }
    }

    @Test
    fun agendaFiltersClockDatesWithoutHidingEventsOrOfferingBlockedSwitches() {
        val monday = java.time.LocalDate.of(2026, 12, 14)
        fun clock(name: String, date: java.time.LocalDate): JsonObject {
            val next =
                date
                    .atTime(9, 0)
                    .atZone(java.time.ZoneId.systemDefault())
                    .toInstant()
                    .toEpochMilli()
            return wireJson
                .parseToJsonElement(
                    """{"name":"$name","id":"$name","trigger":{"type":"clock","cron":"0 9 * * 1"},"nextRun":$next}"""
                )
                .jsonObject
        }
        val rules =
            listOf(
                clock("Après", monday.plusWeeks(1)),
                clock("Avant", monday),
                wireJson
                    .parseToJsonElement(
                        """{"name":"Messages","id":"event","trigger":{"type":"plugin","hook":"message"},"allowed":{"disable":true}}"""
                    )
                    .jsonObject,
                wireJson
                    .parseToJsonElement(
                        """{"name":"Revue","id":"budget","trigger":{"type":"clock"},"nextRun":0,"blocks":[{"kind":"budgetExhausted"}],"allowed":{"enable":true}}"""
                    )
                    .jsonObject,
                wireJson
                    .parseToJsonElement(
                        """{"name":"Alerte","id":"paused","trigger":{"type":"clock"},"blocks":[{"kind":"emergencyPaused"}],"allowed":{}}"""
                    )
                    .jsonObject,
            )
        val toggled = AtomicReference<String>()
        val opened = AtomicReference<String>()
        var tab by mutableStateOf(RuleTab.Week)
        compose.setContent {
            CairnTheme {
                RuleAgenda(
                    tab,
                    rules,
                    null,
                    { "Agent" },
                    "",
                    false,
                    opened::set,
                    { toggled.set(it.text("id")) },
                    null,
                )
            }
        }
        // What does not run by itself comes first, and cannot be started from here.
        compose.onNodeWithText("À corriger").assertExists()
        compose.onNodeWithText("Limite horaire atteinte").assertIsDisplayed()
        compose.onNodeWithText("Alerte").assertIsDisplayed()
        compose.onNodeWithContentDescription("Activer Revue").assertDoesNotExist()
        compose.onNodeWithText("Avant").performScrollTo().performClick()
        assertEquals("Avant", opened.get())
        val list = compose.onNodeWithTag("rules")
        list.performScrollToNode(hasContentDescription("Semaine suivante"))
        compose.onNodeWithContentDescription("Semaine suivante").performClick()
        compose.onNodeWithText("Avant").assertDoesNotExist()
        list.performScrollToNode(hasText("Après"))
        list.performScrollToNode(hasText("Toutes les dates"))
        compose.onNodeWithText("Toutes les dates").performClick()
        list.performScrollToNode(hasText("Avant"))
        list.performScrollToNode(hasContentDescription("Activer Messages"))
        compose.onNodeWithContentDescription("Activer Messages").performClick()
        assertEquals("event", toggled.get())

        compose.runOnIdle { tab = RuleTab.All }
        list.performScrollToNode(hasText("Actives"))
        list.performScrollToNode(hasContentDescription("Activer Messages"))
        compose.onNodeWithContentDescription("Semaine suivante").assertDoesNotExist()
    }

    // The editor keeps its save button enabled so assistive technologies can activate it
    // and hear what is missing: a rule is ready once it no longer reads as incomplete.
    private val ruleReady = !hasStateDescription("Règle incomplète")

    @Test
    fun openingAOneShotKeepsTheExactSavedInstant() {
        val changes = AtomicBoolean(false)
        val instant = java.time.Instant.parse("2028-10-29T01:30:25Z").toEpochMilli()
        compose.setContent {
            CairnTheme {
                ClockScheduleFields(HookRuleTrigger.C(at = instant, timezone = "Europe/Paris")) {
                    changes.set(true)
                }
            }
        }
        compose.onNodeWithText("Une fois").assertIsSelected()
        compose.runOnIdle { assertFalse(changes.get()) }
    }

    @Test
    fun onlySimpleSchedulesAreShownAsChoices() {
        val sunday = clockPreset("5 18 * * 7,1")!!
        assertEquals(ClockMode.Weekly, sunday.mode)
        assertEquals("5 18 * * 1,0", sunday.cron())
        assertEquals(ClockMode.Daily, clockPreset(" 0  9 * * * ")!!.mode)
        for (cron in
            listOf(
                "",
                "0 9 * *",
                "0 9 1 * *",
                "0 9 * 6 *",
                "*/5 * * * *",
                "60 9 * * *",
            )) assertNull(clockPreset(cron))
        for (days in listOf("1-5", "8", "MON", "1,,2")) assertNull(clockPreset("0 9 * * $days"))
    }

    @Test
    fun aWeeklyScheduleIsChosenWithoutWritingCron() {
        val edited = AtomicReference<HookRuleTrigger.C>()
        compose.setContent {
            CairnTheme {
                Column {
                    ClockScheduleFields(
                        HookRuleTrigger.C(cron = "30 7 * * *", timezone = "UTC"),
                        changed = edited::set,
                    )
                }
            }
        }
        compose.onNodeWithText("Chaque jour").assertIsSelected()
        compose.onNodeWithText("Chaque semaine").performClick()
        compose.runOnIdle { assertEquals("30 7 * * 1", edited.get().cron) }
        compose.onNodeWithContentDescription("dimanche").performClick()
        compose.runOnIdle { assertEquals("30 7 * * 1,0", edited.get().cron) }
        compose.onNodeWithContentDescription("lundi").performClick()
        // The last day stays: a week without any would never run.
        compose.onNodeWithContentDescription("dimanche").performClick().assertIsOn()
        compose.runOnIdle { assertEquals("30 7 * * 0", edited.get().cron) }
        compose.onNodeWithText("Chaque jour").performClick()
        compose.onNodeWithText("Chaque semaine").performClick()
        compose.runOnIdle { assertEquals("30 7 * * 0", edited.get().cron) }
        compose.onNodeWithText("Cron").performClick()
        compose.onNodeWithText("Cron (cinq champs)").performTextReplacement("*/5 * * * *")
        compose.runOnIdle { assertEquals("*/5 * * * *", edited.get().cron) }
    }

    @Test
    fun oneShotTimezoneEditAllowsAnInvalidDraftWithoutThrowing() {
        val edited = AtomicReference<HookRuleTrigger.C>()
        compose.setContent {
            CairnTheme {
                ClockScheduleFields(
                    HookRuleTrigger.C(at = 60_000, timezone = "UTC"),
                    changed = edited::set,
                )
            }
        }
        compose.onNodeWithText("Fuseau horaire (IANA)").performTextReplacement("Europe/Paris")
        compose.runOnIdle {
            assertEquals("Europe/Paris", edited.get().timezone)
            assertEquals(null, edited.get().at)
        }
    }

    @Test
    fun agentScopeUsesServerRelationshipsAndClearingReloadsAllRules() {
        val target = "00000000-0000-4000-8000-000000000099"
        val requests = CopyOnWriteArrayList<String>()
        fun response(body: String) =
            MockResponse().setHeader("Content-Type", "application/json").setBody(body)
        val directed =
            """{"id":"directed","name":"Conversation par clé","executionAgentId":"$MAIN_AGENT_ID","startedAgentIds":[],"toolInstanceIds":[],"creatorAccountId":"owner","version":1,"blocks":[],"trigger":{"type":"cairn","hook":"replyReady"}}"""
        val unrelated =
            directed.replace("directed", "unrelated").replace("Conversation par clé", "Autre règle")
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val url = request.requestUrl!!
                        if (url.encodedPath.endsWith("/hook-rules")) {
                            requests += url.encodedQuery.orEmpty()
                            return response(
                                if (url.queryParameter("agentId") == target)
                                    """{"rules":[$directed]}"""
                                else """{"rules":[$directed,$unrelated]}"""
                            )
                        }
                        if (url.encodedPath.endsWith("/hook-rules/catalog"))
                            return response(wireJson.encodeToString(rootSchemaCatalog()))
                        return response(
                            when {
                                url.encodedPath == "/api/account/session" -> beaconAccountFixture()
                                url.encodedPath == "/api/installations" ->
                                    beaconInstallationsFixture()
                                url.encodedPath.endsWith("/api/projects") -> """{"projects":[]}"""
                                url.encodedPath.endsWith("/api/agents") -> """{"agents":[]}"""
                                url.encodedPath.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                else -> "[]"
                            }
                        )
                    }
                }
            val origin = server.url("/").toString()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    object : SessionVault {
                        override fun read(origin: String): String? = null

                        override fun write(origin: String, cookie: String?) {}
                    },
                    beaconOrigin = "",
                )
            val ui = FixtureUi(compose)
            try {
                ui.setContent(vm) {
                    LaunchedEffect(Unit) {
                        vm.state.first { it.ready }
                        vm.connect(origin)
                    }
                    val state by vm.state.collectAsState()
                    CairnTheme {
                        if (state.installation != null)
                            RulesScreen(vm, state, agentFilter = target, edit = {})
                    }
                }
                compose.waitUntil(20000) {
                    compose
                        .onAllNodesWithText("Conversation par clé")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertTrue(requests.contains("agentId=$target"))
                compose.onNodeWithText("Autre règle").assertDoesNotExist()
                compose.onNodeWithTag("rules-scope").performClick()
                compose.onNodeWithText("Toutes les règles").performClick()
                compose.waitUntil(20000) {
                    compose.onAllNodesWithText("Autre règle").fetchSemanticsNodes().isNotEmpty()
                }
                assertTrue(requests.contains(""))
            } finally {
                ui.close()
            }
        }
    }

    @Test
    fun aMissingAgentOrPluginRequiresAnExplicitChoice() {
        val catalog =
            rootSchemaCatalog()
                .copy(agents = listOf(RuleCatalogAgent(MAIN_AGENT_ID, "Other", false)))
        assertTrue(starterCode(catalog, "", "").contains(MAIN_AGENT_ID))
        val starter = starterCode(catalog, "missing", "stale")
        assertFalse(starter.contains(MAIN_AGENT_ID))
        assertTrue(starter.contains("indisponible"))
        assertTrue(starter.contains("""plugin("stale", "")"""))
    }

    @Test fun aLostCreationResponseKeepsTheLaterDraft() = recoverCreation(false)

    @Test fun aRecoveredCreationKeepsItsIdentityAcrossRecreation() = recoverCreation(true)

    @Test
    fun aKnownCreationRejectionAllowsCorrectingTheDraft() =
        recoverCreation(false, rejectionStatus = 400)

    @Test
    fun anUnavailableWorkerDoesNotEnableTheStaleDraft() =
        recoverCreation(false, rejectionStatus = 502)

    @Test
    fun aLostReplacementResponseDoesNotWriteAnotherVersion() =
        recoverCreation(false, replace = true)

    @Test
    fun aTimezoneWhitespaceEditKeepsTheSavedOneTimeInstant() {
        val at = java.time.Instant.parse("2027-10-31T01:30:17.234Z").toEpochMilli()
        val initial = build.cairn.contracts.HookRuleTrigger.C(at = at, timezone = "Europe/Paris")
        var changed: build.cairn.contracts.HookRuleTrigger.C? = null
        compose.setContent { CairnTheme { ClockScheduleFields(initial) { changed = it } } }
        compose.onNodeWithText("Fuseau horaire (IANA)").performTextReplacement("Europe/Paris ")
        compose.runOnIdle {
            assertEquals(at, changed?.at)
            assertEquals("Europe/Paris", changed?.timezone)
        }
    }

    private fun recoverCreation(
        restore: Boolean,
        rejectionStatus: Int? = null,
        replace: Boolean = false,
    ) {
        val id = "da2dd0ad-91ce-4566-b426-77c03628f59e"
        val unavailable = AtomicBoolean(true)
        val catalogUnavailable = AtomicBoolean(false)

        val reject = rejectionStatus != null
        val failureMessage =
            if (reject) "Creation rejected"
            else if (replace) "Uncertain replacement" else "Uncertain creation"
        val closed = AtomicBoolean(false)
        val stored = AtomicReference<JsonObject?>(null)
        val writes = CopyOnWriteArrayList<Pair<String, JsonObject>>()

        val initialTrigger = """{"type":"cairn","hook":"replyReady"}"""
        val triggerTitle = "Reply ready"

        fun record(definition: JsonObject, version: Int) = buildJsonObject {
            put("id", if (replace) id else writes.first().second.text("creationId"))
            put("revision", "revision-$version")
            put("version", version)
            put("definition", definition)
            put("allowed", buildJsonObject { put("edit", true) })
        }
        if (replace) {
            val initial =
                wireJson
                    .parseToJsonElement(
                        """{"name":"Original","description":"","trigger":$initialTrigger,"executionAgentId":"$MAIN_AGENT_ID","limits":{"triggeringsPerHour":60,"conversationsPerHour":5},"steps":[{"type":"action","id":"save","action":{"type":"storeValue","scope":"rule","name":"last","value":{"type":"literal","value":0}}}]}"""
                    )
                    .jsonObject
            stored.set(record(initial, 1))
        }
        fun json(body: String, status: Int = 200) =
            MockResponse()
                .setResponseCode(status)
                .setHeader("Content-Type", "application/json")
                .setBody(body)
        val catalog =
            """{"agents":[{"agentId":"$MAIN_AGENT_ID","name":"Assistant","native":false}],"hooks":[{"agentIds":["$MAIN_AGENT_ID"],"title":"$triggerTitle","description":"","payloadSchema":null,"resourceFields":[],"trigger":$initialTrigger}],"tools":[],"actions":[],"conditions":[],"operators":[],"functions":[],"variables":[],"limits":{"defaultLimits":{"triggeringsPerHour":60,"conversationsPerHour":5},"maxTriggeringsPerHour":100,"maxConversationsPerHour":10,"maxChainDepth":8,"maxConversationValuesBytes":262144,"maxWaitSeconds":604800,"maxSteps":500,"maxToolCalls":100,"maxNodes":100}}"""

        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.requestUrl!!.encodedPath
                        if (path.endsWith("/hook-rules/validate")) {
                            val requestBody = wireJson.parseToJsonElement(request.body.readUtf8())
                            val proposed = requestBody.obj("definition")
                            val code = (proposed ?: requestBody).text("code")
                            // Once a one-shot has fired, a title-only edit requires the
                            // committed identity even before an uncertain POST is retried.
                            if (
                                !replace &&
                                    stored.get() != null &&
                                    requestBody.text("ruleId") != stored.get().text("id")
                            )
                                return json(
                                    """{"problems":[{"path":"/trigger/at","message":"Choose a future date and time."}],"warnings":[]}"""
                                )
                            if (code == "invalid")
                                return json("""{"error":"Invalid JavaScript"}""", 400)
                            if (code == "bad limits")
                                return json(
                                    """{"problems":[{"path":"/limits/triggeringsPerHour","message":"Check hourly limit"}],"warnings":[]}"""
                                )
                            val snapshot = buildJsonObject {
                                if (proposed != null) put("handler", proposed.obj("handler")!!)
                                put("code", code)
                                put(
                                    "name",
                                    if ("Latest draft" in code) "Latest draft" else "Original",
                                )
                                put("steps", JsonArray(emptyList()))
                            }
                            return json("""{"definition":$snapshot,"problems":[],"warnings":[]}""")
                        }
                        if (path.endsWith("/hook-rules/catalog")) {
                            if (catalogUnavailable.get())
                                return json("""{"error":"Catalog unavailable"}""", 503)
                            return json(catalog)
                        }
                        if (request.method == "POST" && path.endsWith("/hook-rules")) {
                            val body =
                                wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                            writes += "POST" to body
                            if (!unavailable.get() || !reject)
                                stored.compareAndSet(null, record(body.obj("definition")!!, 1))
                            return if (unavailable.get())
                                json("""{"error":"$failureMessage"}""", rejectionStatus ?: 503)
                            else json(stored.get().toString())
                        }
                        if (path.endsWith("/hook-rules/${stored.get().text("id")}")) {
                            if (request.method == "PUT") {
                                val body =
                                    wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                                writes += "PUT" to body
                                if (body.text("revision") != stored.get().text("revision"))
                                    return json("""{"error":"Revision conflict"}""", 409)
                                val nextVersion = stored.get().text("version").toInt() + 1
                                stored.set(record(body.obj("definition")!!, nextVersion))
                                if (replace && unavailable.get())
                                    return json("""{"error":"$failureMessage"}""", 503)
                            }
                            return json(stored.get().toString())
                        }
                        return json(
                            when {
                                path == "/api/account/session" -> beaconAccountFixture()
                                path == "/api/installations" -> beaconInstallationsFixture()
                                path.endsWith("/api/projects") -> """{"projects":[]}"""
                                path.endsWith("/api/agents") -> """{"agents":[]}"""
                                path.endsWith("/api/mcps") -> """{"mcps":[]}"""
                                else -> "[]"
                            }
                        )
                    }
                }
            val origin = server.url("/").toString()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    object : SessionVault {
                        override fun read(origin: String): String? = null

                        override fun write(origin: String, cookie: String?) {}
                    },
                    beaconOrigin = "",
                )
            val models = ViewModelStore().apply { put("fixture", vm) }
            var mounted by mutableStateOf(true)
            val restoration = StateRestorationTester(compose)
            restoration.setContent {
                if (!mounted) return@setContent
                LaunchedEffect(Unit) {
                    vm.state.first { it.ready }
                    vm.connect(origin)
                }
                val state by vm.state.collectAsState()
                CairnTheme {
                    if (state.installation != null && !closed.get())
                        RuleEditorScreen(
                            vm,
                            state,
                            if (replace) id else "",
                            saved = { closed.set(true) },
                            back = {},
                        )
                }
            }
            fun waitFor(test: () -> Boolean) =
                compose.waitUntil(20000) {
                    compose.onAllNodes(isRoot()).fetchSemanticsNodes()
                    test()
                }
            val editor = compose.onNodeWithTag("rule-code")
            val save = compose.onNodeWithTag("rule-save")
            fun submit() {
                waitFor {
                    compose
                        .onAllNodes(hasTestTag("rule-save") and isEnabled())
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                save.performClick()
            }
            try {
                waitFor {
                    compose.onAllNodesWithTag("rule-code").fetchSemanticsNodes().isNotEmpty()
                }
                editor.assertTextContains(
                    if (replace) "Original" else "await cairn.storeValue",
                    substring = true,
                )
                assertTrue(
                    editor.ruleLayout().spanStyles.map { it.item.color }.distinct().size >= 2
                )
                editor.performTextReplacement("invalid")
                waitFor {
                    compose
                        .onAllNodesWithText("Invalid JavaScript", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                save.assertIsNotEnabled()
                if (restore) {
                    editor.performTextReplacement("bad limits")
                    waitFor {
                        compose
                            .onAllNodesWithText("Check hourly limit", substring = true)
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    save.assertIsNotEnabled()
                }
                val original =
                    if (replace) "return rule({ name: 'Original' })"
                    else "await cairn.storeValue('name', 'Original')"
                editor.performTextReplacement(original)
                submit()
                waitFor {
                    compose
                        .onAllNodesWithText(failureMessage, substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                unavailable.set(false)
                val latest = "await cairn.storeValue('name', 'Latest draft')"
                if (!replace) editor.performTextReplacement(latest)
                if (restore) {
                    catalogUnavailable.set(true)
                    restoration.emulateSavedInstanceStateRestore()
                    val retry = "Réessayer le chargement"
                    waitFor {
                        compose.onAllNodesWithText(retry).fetchSemanticsNodes().isNotEmpty()
                    }
                    editor.assertTextContains(latest)
                    save.assertIsNotEnabled()
                    catalogUnavailable.set(false)
                    compose.onNodeWithText(retry).performScrollTo().performClick()
                    waitFor {
                        compose.onAllNodesWithText(retry).fetchSemanticsNodes().isEmpty()
                    }
                    editor.assertTextContains(latest)
                }
                submit()
                if (!reject && !replace) {
                    val next = "Enregistrer mon brouillon à la suite"
                    waitFor {
                        compose
                            .onAllNodes(hasText(next) and isEnabled())
                            .fetchSemanticsNodes()
                            .isNotEmpty()
                    }
                    compose
                        .onNodeWithText("Voir la version enregistrée")
                        .performScrollTo()
                        .performClick()
                    compose
                        .onNodeWithText("Paramètres enregistrés")
                        .performScrollTo()
                        .performClick()
                    compose
                        .onNodeWithText("\"name\": \"Original\"", substring = true)
                        .performScrollTo()
                        .assertIsDisplayed()
                    compose.onNodeWithText(next).performScrollTo().performClick()
                }
                waitFor { closed.get() }
                if (!replace) {
                    assertEquals(
                        1,
                        writes
                            .filter { it.first == "POST" }
                            .map { it.second.text("creationId") }
                            .distinct()
                            .size,
                    )
                    assertEquals(
                        listOf(original, latest),
                        writes
                            .filter { it.first == "POST" }
                            .map { it.second.obj("definition").text("code") },
                    )
                }
                assertEquals(if (reject) 1 else 2, stored.get()!!["version"]!!.jsonPrimitive.int)
                assertEquals(
                    if (replace) original else latest,
                    stored.get().obj("definition").text("code"),
                )
            } finally {
                compose.runOnUiThread { mounted = false }
                compose.waitForIdle()
                compose.runOnUiThread { models.clear() }
            }
        }
    }
}

internal fun rootSchemaCatalog(composed: Boolean = false): HookRuleCatalog {
    val schema =
        wireJson.parseToJsonElement(
            """{"type":"object","${'$'}ref":"#/${'$'}defs/Input","${'$'}defs":{"Input":{"type":"object","required":["text"],"properties":{"text":{"type":"string","title":"Message","minLength":1}}}}}"""
        )
    return HookRuleCatalog(
        actions = emptyList(),
        agents = emptyList(),
        conditions = emptyList(),
        functions = emptyList(),
        hooks = emptyList(),
        limits =
            RuleCatalogLimits(
                defaultLimits = HookRuleLimits(conversationsPerHour = 5, triggeringsPerHour = 60),
                maxConversationsPerHour = 10,
                maxChainDepth = 8,
                maxConversationValuesBytes = 262144,
                maxNodes = 100,
                maxSteps = 500,
                maxToolCalls = 100,
                maxTriggeringsPerHour = 100,
                maxWaitSeconds = 604800,
            ),
        operators = emptyList(),
        tools =
            listOf(
                RuleCatalogTool(
                    agentIds = listOf(MAIN_AGENT_ID),
                    description = "",
                    inputSchema =
                        if (composed)
                            JsonObject(
                                schema.jsonObject.filterKeys { it != "\$ref" } +
                                    ("allOf" to
                                        JsonArray(
                                            listOf(
                                                ruleObject(
                                                    "\$ref" to schema.jsonObject.getValue("\$ref")
                                                )
                                            )
                                        ))
                            )
                        else schema,
                    instanceId = "00000000-0000-4000-8000-000000000015",
                    instanceName = "Root schema",
                    pluginId = "root",
                    resourceFields = emptyList(),
                    tool = "root_post",
                )
            ),
        variables = emptyList(),
    )
}
