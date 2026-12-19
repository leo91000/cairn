package build.cairn.app.ui

import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Test

class ReplyTableTest {
    @Test
    fun tapsAccumulateBeforeEvaluationAndHiddenOwnersRemainPrivate() {
        val a = JsonPrimitive("a")
        val b = JsonPrimitive("b")
        val linked = buildJsonObject {
            put("selectionId", "owner")
            put("selection", JsonArray(emptyList()))
        }
        var owner = buildJsonObject {}
        fun tap(key: JsonElement) {
            val next = linked.toggleRow(owner, key)
            owner = buildJsonObject { put("selected", JsonArray(next)) }
        }
        tap(a)
        tap(b)
        assertEquals(listOf(a, b), linked.tableSelection(owner))
        tap(a)
        assertEquals(listOf(b), linked.tableSelection(owner))
        val locked = JsonObject(linked + ("locked" to JsonPrimitive(true)))
        assertEquals(emptyList<JsonElement>(), locked.tableSelection(owner))
        assertEquals(emptyList<JsonElement>(), locked.toggleRow(owner, a))
    }
}
