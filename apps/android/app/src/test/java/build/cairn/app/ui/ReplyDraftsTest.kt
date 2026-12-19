package build.cairn.app.ui

import build.cairn.app.data.ReplyDrafts
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class ReplyDraftsTest {
    @Test
    fun recreatedDocumentHandlerConsumesOriginalExportOnlyOnce() {
        val retained = ReplyDrafts()
        val snapshot = ReplyDrafts.Export("chat", "pdf", "Original")
        assertTrue(retained.beginExport(snapshot))
        assertFalse(retained.beginExport(snapshot.copy(text = "Replacement")))
        val recreated = retained::takeExport
        assertEquals(snapshot, recreated())
        assertNull(recreated())
        assertTrue(retained.beginExport(snapshot))
        retained.discard("chat")
        assertNull(recreated())
        assertTrue(retained.beginExport(snapshot))
        retained.clear()
        assertNull(recreated())
    }

    @Test
    fun unicodeIsNotSplitAcrossDraftLimits() {
        assertEquals("a", "a🙂b".replyPrefix(2))
        assertEquals("a🙂", "a🙂b".replyPrefix(3))
    }

    @Test
    fun reviewUsesPendingCellsAcrossPercentileNormalization() {
        val raw =
            """{"aggregate":{"op":"percentile","p":50.0},"pending":[{"row":"a","column":"cost","value":"7"}]}"""
        val controls = Json.parseToJsonElement(raw).jsonObject
        val node = buildJsonObject {
            put("value", Json.parseToJsonElement(raw.replace("50.0", "50")))
        }
        assertTrue(reviewedGridCells(node, controls))
        assertFalse(
            reviewedGridCells(node, Json.parseToJsonElement(raw.replace("7", "8")).jsonObject)
        )
    }

    @Test
    fun localizedDisplayRoundsTiesAwayFromZero() {
        val numbers = replyNumberFormat(java.util.Locale.FRANCE)
        assertEquals("0,007813", JsonPrimitive(0.0078125).displayValue(numbers))
        assertEquals("-0,007813", JsonPrimitive(-0.0078125).displayValue(numbers))
    }

    @Test
    fun editsBelongToOneConversationAndOneBlock() {
        val drafts = ReplyDrafts()
        val key = ReplyDrafts.Key("chat", "entry", "block")
        val entry =
            ReplyDrafts.Draft(
                "original definition",
                buildJsonObject { put("quantity", 3) },
                mapOf("tabs" to "next"),
            )
        drafts[key] = entry
        val second = key.copy(chat = "second")
        assertNull(drafts[second])
        assertNull(drafts[key.copy(block = "another")])
        assertNull(drafts[key.copy(card = "later")])
        drafts[second] = entry
        drafts.discard("chat")
        assertNull(drafts[key])
        assertEquals(entry, drafts[second])
        drafts.clear()
        assertNull(drafts[second])
    }

    @Test
    fun copyFallbackPreservesProseQuotedExamplesAndLineEndings() {
        val example = "> ```cairn-ui\n> sample\n> ```\n\n````md\n```cairn-ui\nexample\n```\n````\n"
        val source =
            example +
                "before\r\n```cairn-ui\r\n{\"id\":\"one\"}\r\n ```\r\nafter\n```cairn-ui\npartial"
        assertEquals(
            example + "before\r\n[Réponse interactive]\r\nafter\n[Réponse interactive]",
            ReplyRuntime.fallbackSnapshot(source),
        )
    }

    @Test
    fun listExamplesAndInlineCodeDoNotSwallowTheNextReply() {
        val prefix = "- ```sh\n  echo 1\n  ```\n\n```inline```\n"
        assertEquals(
            prefix + "[Réponse interactive]",
            ReplyRuntime.fallbackSnapshot(prefix + "```cairn-ui\n{}\n```"),
        )
    }

    @Test
    fun preserveLiteralHtmlInFallbackCopy() {
        val block = "```cairn-ui\n{}\n```"
        val quoted = "<PRE><code>\n$block\n</code></pre>\n<!--\n$block\n-->\n"
        assertEquals(
            quoted + "[Réponse interactive]",
            ReplyRuntime.fallbackSnapshot(quoted + block),
        )
    }

    @Test
    fun oversizedSnapshotOmitsOnlyActiveBlocks() {
        val text = "a".repeat(500001) + "\n~~~md\n```cairn-ui\nexample\n```\n~~~\n"
        assertEquals(
            text + "[Réponse interactive]\nend",
            ReplyRuntime.fallbackSnapshot(text + "```cairn-ui\nprivate\n```\nend"),
        )
    }
}
