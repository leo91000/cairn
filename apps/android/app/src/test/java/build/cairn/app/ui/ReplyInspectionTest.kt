package build.cairn.app.ui

import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class ReplyInspectionTest {
    @Test
    fun navigationAndReviewChangesInvalidateOnlyDependentSelections() {
        val state = buildJsonObject {
            put("focus", "0:1")
            put("through", 3)
            put("review", true)
            put("width", 80)
            put("height", 40)
            put("end", 12)
        }
        val next = inspectionEdit(state, "file", JsonPrimitive("new"))
        assertFalse("through" in next)
        assertFalse("focus" in next)
        assertTrue("review" in next)
        assertFalse("review" in inspectionEdit(state, "reviews", buildJsonObject {}))
        assertFalse("end" in inspectionEdit(state, "start", JsonPrimitive(15)))
        val moved = inspectionEdit(state, "x", JsonPrimitive(50))
        assertEquals(JsonPrimitive(50), moved["width"])
        assertEquals(JsonPrimitive(40), moved["height"])
        assertEquals(JsonPrimitive(80), state["width"])
    }
}
