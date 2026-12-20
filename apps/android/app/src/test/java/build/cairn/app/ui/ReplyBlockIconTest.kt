package build.cairn.app.ui

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Test

/** The block badge follows the web's `replyIcon` in `reply-look.ts`. */
class ReplyBlockIconTest {
    private fun icon(nodes: String) =
        replyBlockIcon(Json.parseToJsonElement(nodes).jsonArray.map { it.jsonObject })

    @Test
    fun `the badge comes from the first meaningful node, past layouts and headings`() {
        assertEquals("✨", icon("[]"))
        assertEquals(
            "🗺",
            icon(
                """[{"kind":"heading","label":"Sites"},{"kind":"text","label":"…"},
                {"kind":"stack","children":[{"kind":"divider"},{"kind":"map"}]}]"""
            ),
        )
        assertEquals("✨", icon("""[{"kind":"heading","label":"Only a title"}]"""))
        assertEquals("📝", icon("""[{"kind":"checkbox"}]"""))
        assertEquals("🔀", icon("""[{"kind":"toggle"}]"""))
        assertEquals("📈", icon("""[{"kind":"table","plot":"trend"}]"""))
        assertEquals("🗂", icon("""[{"kind":"table"}]"""))
        assertEquals("🖼", icon("""[{"kind":"multi","format":"gallery"}]"""))
        assertEquals("✅", icon("""[{"kind":"multi","format":"rank"}]"""))
        assertEquals("📊", icon("""[{"kind":"card","children":[{"kind":"progress"}]}]"""))
    }
}
