package build.cairn.app.ui

import androidx.compose.runtime.saveable.SaverScope
import build.cairn.app.data.*
import java.io.File
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class SensitiveDraftTest {
    @Test
    fun largeQuotedAssignmentsAreHandledWithoutRecursion() {
        val longValue = "x".repeat(45000)
        assertEquals("⟦masqué 0⟧", safeDraftText("password: '$longValue'"))
    }

    @Test
    fun sharedFormatsAndImportSanitization() {
        val fixtures = File(System.getProperty("cairn.sensitiveTextCorpus")).readText()
        for (row in wireJson.parseToJsonElement(fixtures).jsonArray) {
            val text = row.jsonObject.getValue("text").jsonPrimitive.content
            val matches =
                row.jsonObject.getValue("matches").jsonArray.map { it.jsonPrimitive.content }
            assertEquals(matches, sensitiveText.findAll(text).map { it.value }.toList())
            assertFalse(sensitiveText.containsMatchIn(safeDraftText(text)))
            assertFalse(sensitiveText.containsMatchIn(protectedComment(text)))
            if (matches.isEmpty()) assertEquals(text, safeDraftText(text))
        }
    }

    @Test
    fun reviewValuesAndPermissionsNeverSurviveRestoration() {
        val synthetic = "unrecognized fixture"
        val composer = ComposerState(ChatDraft(text = "hello "))
        composer.review.hide(composer.field, synthetic)
        val marker = hiddenMarker.find(composer.text)!!.value
        assertTrue(composer.review.ready(composer.text))
        assertEquals(composer.text, composer.review.forDelivery(composer.text, composer.text))
        composer.review.include(marker, composer.text)
        assertTrue(composer.review.ready(composer.text))
        assertEquals("hello $synthetic", composer.review.forDelivery(composer.text, composer.text))
        assertEquals(composer.text, composer.review.forDelivery(composer.text, composer.text))
        composer.review.include(marker, composer.text)
        assertFalse(composer.review.included(marker, composer.text + marker))
        assertFalse(composer.review.included(marker, composer.text + " changed"))
        val saver = ComposerState.saver(null)
        val saved = checkNotNull(with(saver) { SaverScope { true }.save(composer) })
        assertFalse(saved.toString().contains(synthetic))
        val restored = checkNotNull(saver.restore(saved))
        assertTrue(restored.review.ready(restored.text))
        assertEquals(restored.text, restored.review.forDelivery(restored.text, restored.text))
        assertFalse(restored.review.canInclude(marker, restored.text))
        restored.review.remove(marker, restored.field)
        assertEquals("hello ", restored.text)
    }

    @Test
    fun editingAndRestoringMessagesNeverReinsertDetectedText() {
        val value = "ghp_0123456789abcdefghij"
        val composer = ComposerState(ChatDraft())
        val message = ChatMessage(id = "edit", text = "before $value after")
        composer.edit(message, "codex")
        assertFalse(composer.text.contains(value))
        composer.restore(listOf(message), "codex")
        assertFalse(composer.text.contains(value))
        assertFalse(composer.draft(null).text.contains(value))
        assertTrue(composer.review.ready(composer.text))
        assertEquals(composer.text, composer.review.forDelivery(composer.text, composer.text))
    }
}
