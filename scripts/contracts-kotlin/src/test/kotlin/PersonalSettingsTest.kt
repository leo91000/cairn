import build.cairn.contracts.*
import kotlin.test.*
import kotlinx.serialization.json.*

class PersonalSettingsTest {
    private val json = Json { encodeDefaults = true }

    private inline fun <reified T> roundTrip(values: JsonElement) =
        values.jsonArray.map {
            val decoded = json.decodeFromJsonElement<T>(it)
            assertEquals(it, json.encodeToJsonElement(decoded))
            decoded
        }

    @Test
    fun personalStateAndSettingsRetainTheirWireMeaning() {
        val corpus = json.contractFixture("personal-settings-contracts.json")
        val marks = roundTrip<MarkReadInput>(corpus.getValue("marks"))
        assertEquals(3, marks[0].items.size)
        val snoozes = roundTrip<SetConversationSnoozeInput>(corpus.getValue("snoozes"))
        assertIs<ConversationSnoozeAction.B>(snoozes[1].action)
        assertEquals(1761886400000L, (snoozes[0].action as ConversationSnoozeAction.A).until)
        roundTrip<SetConversationSnoozeOutput>(corpus.getValue("snoozeOutputs"))
        roundTrip<InstallationSettings>(corpus.getValue("settings"))
        roundTrip<InstallationOverview>(corpus.getValue("overviews"))
        roundTrip<ListAuditOutput>(corpus.getValue("audits"))
        corpus.getValue("invalidSnoozes").jsonArray.forEach {
            assertFails(it.toString()) {
                json.decodeFromJsonElement<SetConversationSnoozeInput>(it)
            }
        }
        corpus.getValue("invalidMarks").jsonArray.forEach {
            assertFails(it.toString()) { json.decodeFromJsonElement<MarkReadInput>(it) }
        }
    }
}
