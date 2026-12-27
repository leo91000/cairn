import build.cairn.contracts.*
import java.io.File
import kotlin.test.*
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*

class ContractsTest {
    private val json = Json { encodeDefaults = true }

    private inline fun <reified T> assertExactRoundTrip(value: JsonElement): T {
        val decoded = json.decodeFromJsonElement<T>(value)
        assertEquals(value, json.encodeToJsonElement(decoded))
        return decoded
    }

    @Test
    fun resumeExecutionSelectionAcceptsSchemaReasoningAndSpeedValues() {
        val fast =
            ResumeExecutionSelection(
                model = "gpt-6-luna",
                reasoning = "xhigh",
                speed = "priority",
            )
        assertEquals("xhigh", fast.reasoning)
        assertEquals("priority", fast.speed)

        val inherited = ResumeExecutionSelection(model = "gpt-6-sol", reasoning = "", speed = "")
        assertFalse(inherited.preserveModel)
        assertFalse(json.encodeToJsonElement(inherited).jsonObject.containsKey("preserveModel"))

        val preserved =
            ResumeExecutionSelection(
                model = "",
                preserveModel = true,
                reasoning = "high",
                speed = "standard",
            )
        assertTrue(
            json.encodeToJsonElement(preserved).jsonObject["preserveModel"] == JsonPrimitive(true)
        )
    }

    @Test
    fun placementCommandsAndExclusiveLifecycleMatchRust() {
        val corpus = json.contractFixture("placement-contracts.json")
        for (value in corpus.getValue("allocations").jsonArray) {
            val allocation = json.decodeFromJsonElement<ExecutionResources>(value)
            val execution =
                json.decodeFromJsonElement<ConversationExecution>(
                    buildJsonObject {
                        put("chatId", "allocation-chat")
                        put("status", "running")
                        put("resources", value)
                    }
                )
            assertEquals(allocation, execution.resources)
            assertFails { json.decodeFromJsonElement<NodeResources>(value) }
        }
        for (value in corpus.getValue("views").jsonArray) {
            val reservation = json.decodeFromJsonElement<ExclusiveReservation>(value)
            assertEquals(
                reservation,
                json.decodeFromJsonElement<ExclusiveReservation>(
                    json.encodeToJsonElement(reservation)
                ),
            )
        }
        val statusValue = buildJsonObject { put("reservations", corpus.getValue("views")) }
        val status = json.decodeFromJsonElement<ExclusiveStatusOutput>(statusValue)
        assertEquals(
            corpus.getValue("views").jsonArray.map {
                json.decodeFromJsonElement<ExclusiveReservation>(it)
            },
            status.reservations,
        )
        assertFails { json.decodeFromJsonElement<ExclusiveStatusOutput>(corpus.getValue("views")) }
        for (value in corpus.getValue("moves").jsonArray) {
            val move = json.decodeFromJsonElement<MoveToNodeInput>(value)
            assertEquals(
                move,
                json.decodeFromJsonElement<MoveToNodeInput>(json.encodeToJsonElement(move)),
            )
        }
        for (value in corpus.getValue("moveOperations").jsonArray) {
            assertExactRoundTrip<NodeMoveOperation>(value)
        }
        for (value in corpus.getValue("acquisitions").jsonArray) {
            val request = json.decodeFromJsonElement<AcquireExclusiveInput>(value)
            assertEquals(
                request,
                json.decodeFromJsonElement<AcquireExclusiveInput>(
                    json.encodeToJsonElement(request)
                ),
            )
        }
        for ((index, value) in corpus.getValue("invalidAcquisitions").jsonArray.withIndex()) {
            // Only the server checks reason length, member UUIDs and uniqueness.
            if (index in 2..4) continue
            assertFails(value.toString()) {
                json.decodeFromJsonElement<AcquireExclusiveInput>(value)
            }
        }
    }

    @Test
    fun nodeInventoryAndCommandsMatchRustWithNativeAuthorityKeptSeparate() {
        val corpus = json.contractFixture("node-contracts.json")
        for (value in corpus.getValue("views").jsonArray) {
            val node = json.decodeFromJsonElement<ExecutionNode>(value)
            assertEquals(
                node,
                json.decodeFromJsonElement<ExecutionNode>(json.encodeToJsonElement(node)),
            )
            assertEquals("protected", node.nativeModeRequest?.mode)
            assertEquals(4L, node.slots)
        }
        for (value in corpus.getValue("commands").jsonArray) {
            val command = json.decodeFromJsonElement<UpdateNodeInput>(value)
            assertEquals("r1", command.node.revision)
            assertEquals(
                command,
                json.decodeFromJsonElement<UpdateNodeInput>(json.encodeToJsonElement(command)),
            )
        }
        corpus.getValue("invalidCommands").jsonArray.forEachIndexed { index, value ->
            // kotlinx accepts numeric strings; the Rust command decoder remains authoritative.
            if (index != 2)
                assertFails(value.toString()) { json.decodeFromJsonElement<UpdateNodeInput>(value) }
        }
    }

    @Test
    fun eventAndHistoryContractsPreserveAdapterBoundariesAndCursors() {
        val corpus = json.contractFixture("event-contracts.json")
        for (event in corpus.getValue("events").jsonArray) {
            assertExactRoundTrip<ChatEvent>(event)
        }
        assertExactRoundTrip<ChatHistoryWindowOutput>(corpus.getValue("windowOutput"))
        assertExactRoundTrip<HistoryPage>(corpus.getValue("history"))
        corpus.getValue("invalidEvents").jsonArray.forEach { value ->
            assertFails(value.toString()) { json.decodeFromJsonElement<ChatEvent>(value) }
        }
    }

    @Test
    fun timelineCardsChangesAndWindowsRoundTripLikeRust() {
        val corpus = json.contractFixture("timeline-contracts.json")
        for (entry in corpus.getValue("entries").jsonArray) {
            assertExactRoundTrip<TimelineEntry>(entry)
        }
        for (change in corpus.getValue("changes").jsonArray) {
            assertExactRoundTrip<TimelineChange>(change)
        }
        assertExactRoundTrip<ChatTimelineOutput>(corpus.getValue("window"))
        corpus.getValue("invalidEntries").jsonArray.forEach { value ->
            assertFails(value.toString()) { json.decodeFromJsonElement<TimelineEntry>(value) }
        }
    }

    @Test
    fun executionStatesAndRetryMatchRust() {
        val corpus = json.contractFixture("run-contracts.json")
        val wire = json.contractWire("run-wire.json")
        val decoder = Json { explicitNulls = false }
        for (field in listOf("states", "retries")) {
            // Normalize omitted nullable timestamps on both sides.
            fun normalize(value: JsonElement): JsonElement =
                if (field == "states")
                    json.encodeToJsonElement(decoder.decodeFromJsonElement<ExecutionState>(value))
                else json.encodeToJsonElement(decoder.decodeFromJsonElement<Retry>(value))

            assertEquals(
                wire.getValue(field).jsonArray.map(::normalize),
                corpus.getValue(field).jsonArray.map(::normalize),
            )
        }
    }

    @Test
    fun mcpSettingsMatchRustDefaultsAndKeepSecretChangesOutOfViews() {
        val corpus = json.contractFixture("mcp-contracts.json")
        val wire = json.contractWire("mcp-wire.json")
        val decoder = Json { explicitNulls = false }
        corpus.getValue("creates").jsonArray.forEachIndexed { index, value ->
            val model = decoder.decodeFromJsonElement<McpInput>(value)
            assertEquals(wire.getValue("creates").jsonArray[index], json.encodeToJsonElement(model))
        }
        wire.getValue("replacements").jsonArray.forEach { value ->
            assertExactRoundTrip<UpdateMcpInput>(value)
            for (field in
                listOf(
                    "name",
                    "transport",
                    "url",
                    "command",
                    "args",
                    "auth",
                    "clientId",
                    "scopes",
                    "allowPrivateNetwork",
                    "enabled",
                    "enabledTools",
                )) {
                val command = value.jsonObject
                val incomplete =
                    JsonObject(
                        command +
                            ("connection" to
                                JsonObject(command.getValue("connection").jsonObject - field))
                    )
                assertFails(field) { json.decodeFromJsonElement<UpdateMcpInput>(incomplete) }
            }
        }
        corpus.getValue("invalidCreates").jsonArray.forEach { value ->
            assertFails(value.toString()) { decoder.decodeFromJsonElement<McpInput>(value) }
        }
    }

    @Test
    fun agentsMatchRustWireAndDefaults() {
        val corpus = json.contractFixture("agent-contracts.json")
        val wire = json.contractWire("agent-wire.json")
        // As in the app decoder, omitted nullable fields decode to null. The wire encoder
        // is explicit: null node selections must not become the local-runner default.
        val decoder = Json(json) { explicitNulls = false }
        for ((index, input) in corpus.getValue("creates").jsonArray.withIndex()) {
            val model = decoder.decodeFromJsonElement<CreateAgentInput>(input)
            assertEquals(wire.getValue("creates").jsonArray[index], json.encodeToJsonElement(model))
        }
        for (value in wire.getValue("views").jsonArray) {
            assertExactRoundTrip<Agent>(value)
        }
        for ((index, value) in corpus.getValue("invalidCreates").jsonArray.withIndex()) {
            // The server checks null and non-v4 creation IDs, access list items and MCP keys.
            if (index in 5..7 || index in 9..10) continue
            assertFails(value.toString()) { decoder.decodeFromJsonElement<CreateAgentInput>(value) }
        }
    }

    @Test
    fun accountMethodsCorpusDecodesAppResponses() {
        val corpus =
            json
                .parseToJsonElement(
                    File(System.getProperty("cairn.accountMethodsFixtures")).readText()
                )
                .jsonObject
        for (value in corpus.getValue("valid").jsonArray) {
            assertExactRoundTrip<ListAccountMethodsOutput>(value)
        }
        for (value in corpus.getValue("invalid").jsonArray) {
            assertFails(value.toString()) {
                json.decodeFromJsonElement<ListAccountMethodsOutput>(value)
            }
        }
    }

    @Test
    fun projectsMatchRustWireAndDefaults() {
        val corpus = json.contractFixture("project-contracts.json")
        val wire = json.contractWire("project-wire.json")
        for ((index, input) in corpus.getValue("creates").jsonArray.withIndex()) {
            val model = json.decodeFromJsonElement<CreateProjectInput>(input)
            assertEquals(wire.getValue("creates").jsonArray[index], json.encodeToJsonElement(model))
        }
        for (value in wire.getValue("views").jsonArray) {
            val project = assertExactRoundTrip<Project>(value)
            assertEquals(project, json.decodeFromString<Project>(json.encodeToString(project)))
        }
    }

    @Test
    fun qualificationCorpusDecodesAndRoundTrips() {
        val corpus =
            json
                .parseToJsonElement(File(System.getProperty("cairn.contractFixtures")).readText())
                .jsonObject
        val valid =
            corpus.getValue("valid").jsonArray.map {
                json.decodeFromJsonElement<QualificationFixture>(it)
            }
        val expectedWire =
            json
                .parseToJsonElement(File(System.getProperty("cairn.contractWire")).readText())
                .jsonArray
        for ((model, expected) in valid.zip(expectedWire)) {
            val actual = json.encodeToJsonElement(model)
            assertEquals(expected, actual)
            assertTrue(actual.jsonObject.containsKey("nullable"))
        }
        val missingNullable = JsonObject(expectedWire[0].jsonObject - "nullable")
        assertFails { json.decodeFromJsonElement<QualificationFixture>(missingNullable) }
        assertFalse(valid[0].enabled)
        assertNull(valid[0].nullable)
        assertNull(valid[0].omitted)
        assertEquals("mission", valid[0].names.value["run"])
        assertEquals(9007199254740991L, valid[0].count)
        assertTrue(valid[0].result is QualificationResult.A)
        assertEquals(
            "Run already active",
            (valid[1].result as QualificationResult.B).response.error,
        )
        for (value in valid) {
            val encoded = json.encodeToString(value)
            assertEquals(value, json.decodeFromString<QualificationFixture>(encoded))
        }
        assertFalse(json.encodeToJsonElement(valid[0]).jsonObject.containsKey("omitted"))
        for (value in corpus.getValue("invalid").jsonArray) {
            assertFails(value.toString()) {
                json.decodeFromJsonElement<QualificationFixture>(value)
            }
        }
        val input = json.decodeFromString<ResumeChatInput>("""{"chatId":"${valid[0].id}"}""")
        assertEquals(
            input.chatId,
            json
                .decodeFromString<ResumeChatInput>(
                    json.encodeToString(ResumeChatInput(input.chatId))
                )
                .chatId,
        )
    }

    @Test
    fun pluginsPreserveTheirTypedEnvelopeAndManifestJson() {
        val corpus = json.contractFixture("plugin-contracts.json")
        val wire = json.contractWire("plugin-wire.json")
        for ((index, value) in corpus.getValue("inputs").jsonArray.withIndex()) {
            val command = json.decodeFromJsonElement<ManagePluginInput>(value)
            assertEquals(
                wire.getValue("inputs").jsonArray[index],
                json.encodeToJsonElement(command),
            )
        }
        for (value in wire.getValue("outputs").jsonArray) {
            assertExactRoundTrip<ManagePluginOutput>(value)
        }
        for (value in corpus.getValue("invalidInputs").jsonArray) {
            assertFails(value.toString()) { json.decodeFromJsonElement<ManagePluginInput>(value) }
        }
    }

    @Test
    fun packageCommandsAndAsyncResultsMatchTheRustCorpus() {
        val corpus = json.contractFixture("plugin-package-contracts.json")
        for (value in corpus.getValue("installs").jsonArray) {
            json.decodeFromJsonElement<InstallPluginPackageInput>(value)
        }
        for (value in corpus.getValue("invalidInstalls").jsonArray) {
            assertFails(value.toString()) {
                json.decodeFromJsonElement<InstallPluginPackageInput>(value)
            }
        }
        for (value in corpus.getValue("programs").jsonArray) {
            assertExactRoundTrip<PluginProgramInput>(value)
        }
        for (value in corpus.getValue("invalidPrograms").jsonArray) {
            assertFails(value.toString()) { json.decodeFromJsonElement<PluginProgramInput>(value) }
        }
        for (value in corpus.getValue("operations").jsonArray) {
            assertExactRoundTrip<PluginOperation>(value)
        }
    }
}
