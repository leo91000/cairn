package build.cairn.app.ui

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.text.TextRange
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
    fun retryingAReturnAfterRestorationNeitherDuplicatesNorRevivesSecrets() {
        val token = "ghp_0123456789abcdefghij"
        val first = ChatMessage(id = "first", text = "review $token")
        val composer = ComposerState(ChatDraft())
        composer.restore(listOf(first), "codex")
        val marker = hiddenMarker.find(composer.text)!!.value
        assertTrue(composer.review.canInclude(marker, composer.text))

        val saver = ComposerState.saver(null)
        val saved = checkNotNull(with(saver) { SaverScope { true }.save(composer) })
        val restored = checkNotNull(saver.restore(saved))
        restored.restore(listOf(first), "codex")
        assertEquals(composer.text, restored.text)
        assertFalse(restored.review.canInclude(marker, restored.text))

        val second = first.copy(id = "second")
        restored.restore(listOf(first, second), "codex")
        val other = hiddenMarker.find(restored.text)!!.value
        assertNotEquals(marker, other)
        assertEquals("review $other\n\nreview $marker", restored.text)
        assertTrue(restored.review.canInclude(other, restored.text))
        assertFalse(restored.review.canInclude(marker, restored.text))
    }

    @Test
    fun returnedQueueCapturesAreIndependentAndExistingDraftKeepsOnlyItsReview() {
        val composer = ComposerState(ChatDraft(text = "draft "))
        val existing = "existing synthetic example"
        composer.review.hide(composer.field, existing)
        val old = hiddenMarker.find(composer.text)!!.value
        composer.review.include(old, composer.text)

        val first = "ghp_0123456789abcdefghij"
        val second = "sk-0123456789abcdefghij"
        composer.restore(listOf(ChatMessage(id = "returned", text = "$first and $second")), "codex")
        val markers = hiddenMarker.findAll(composer.text).map { it.value }.toList()
        assertEquals(3, markers.distinct().size)
        assertEquals(old, markers.last())
        assertFalse(composer.review.included(old, composer.text))
        assertTrue(markers.all { composer.review.canInclude(it, composer.text) })
        composer.review.remove(markers.first(), composer.field)
        assertTrue(markers[1] in composer.text)
        composer.review.include(markers[1], composer.text)
        assertEquals(
            composer.text.replace(markers[1], second),
            composer.review.forDelivery(composer.text, composer.text),
        )
        composer.review.include(old, composer.text)
        val saver = ComposerState.saver(null)
        val saved = checkNotNull(with(saver) { SaverScope { true }.save(composer) })
        for (value in listOf(existing, first, second)) assertFalse(saved.toString().contains(value))
        val restored = checkNotNull(saver.restore(saved))
        assertEquals(composer.text, restored.text)
        assertTrue(markers.none { restored.review.canInclude(it, restored.text) })
        assertEquals(restored.text, restored.review.forDelivery(restored.text, restored.text))
    }

    @Test
    fun partialKeyConsumesAnExistingClosingDelimiter() {
        val paste = "-----BEGIN PRIVATE KEY-----\nsynthetic"
        val tail = "\nrest\n-----END PRIVATE KEY-----"
        for (manual in listOf(false, true)) {
            val text = "left$paste$tail next"
            val ranges = sensitiveRanges(text, listOf(4 until 4 + paste.length), manual)
            assertEquals(paste + tail, text.substring(ranges.single()))
        }
    }

    @Test
    fun completeClipboardCredentialsPreserveTheFollowingTextAndEarlierDetection() {
        for (paste in
            listOf(
                "API_KEY=synthetic-fixture",
                "Bearer SyntheticFixture000",
                "-----BEGIN PRIVATE KEY-----\nsynthetic partial",
            )) {
            for (manual in listOf(false, true)) {
                val composer = ComposerState(ChatDraft(text = "leftright"))
                fun insert(value: String) {
                    composer.field.edit { selection = TextRange(4) }
                    if (manual) composer.review.hide(composer.field, value)
                    else
                        composer.field.edit {
                            replace(4, 4, value)
                            with(composer.review) { transformInput() }
                        }
                }
                insert(paste)
                assertEquals("left⟦masqué 1⟧right", composer.text)
                insert(paste)
                assertEquals("left⟦masqué 2⟧⟦masqué 1⟧right", composer.text)
                composer.review.include("⟦masqué 1⟧", composer.text)
                assertEquals(
                    "left⟦masqué 2⟧${paste}right",
                    composer.review.forDelivery(composer.text, composer.text),
                )
            }
        }
    }

    @Test
    fun manualPasteWithAnEmbeddedTokenKeepsAdjacentWordsAndPunctuation() {
        val token = "ghp_0123456789abcdefghij"
        for ((paste, after) in
            listOf(
                "foo $token" to "right",
                "first $token. next $token" to ".right and more",
                "two words $token." to "right!",
            )) {
            val composer = ComposerState(ChatDraft(text = "left$after"))
            composer.field.edit { selection = TextRange(4) }
            composer.review.hide(composer.field, paste)
            val marker = hiddenMarker.find(composer.text)!!.value
            assertEquals("left$marker$after", composer.text)
            composer.review.include(marker, composer.text)
            assertEquals(
                "left$paste$after",
                composer.review.forDelivery(composer.text, composer.text),
            )
        }
    }

    @Test
    fun overlappingTokensAndSurroundingCredentialsAreMaskedTogether() {
        val token = "ghp_0123456789abcdefghij"
        for ((prefix, paste) in
            listOf(
                "password=" to "$token/SYNTHETIC_TAIL",
                "Bearer " to "prefix$token/ENDING+PLACEHOLDER",
            )) {
            val text = prefix + paste
            assertEquals("[secret retiré]", protectedComment(text, prefix.length until text.length))
            for (manual in listOf(false, true)) {
                val composer = ComposerState(ChatDraft(text = prefix))
                if (manual) composer.review.hide(composer.field, paste)
                else
                    composer.field.edit {
                        replace(length, length, paste)
                        with(composer.review) { transformInput() }
                    }
                val marker = hiddenMarker.matchEntire(composer.text)!!.value
                assertEquals(marker, composer.draft(null).text)
                composer.review.include(marker, composer.text)
                assertEquals(text, composer.review.forDelivery(composer.text, composer.text))
            }
        }
    }

    @Test
    fun unquotedAssignmentsNeverSplitMarkersFromAutomaticOrManualPaste() {
        val token = "ghp_0123456789abcdefghij"
        for (manual in listOf(false, true)) {
            val prefix = "password=demo-"
            val composer = ComposerState(ChatDraft(text = prefix))
            if (manual) composer.review.hide(composer.field, token)
            else
                composer.field.edit {
                    replace(length, length, token)
                    with(composer.review) { transformInput() }
                }
            val marker = hiddenMarker.matchEntire(composer.text)!!.value
            composer.review.include(marker, composer.text)
            assertEquals(
                prefix + token,
                composer.review.forDelivery(composer.text, composer.text),
            )
        }
    }

    @Test
    fun matchPasteAndContextSeparatelyWithoutAbsorbingAdjacentWords() {
        val token = "sk-proj-0123456789abcdefghij"
        assertEquals(
            "left[secret retiré]right",
            protectedComment("left${token}right", 4 until 4 + token.length),
        )
        val task = "Task-abcdefghijklmnop"
        val composer = ComposerState(ChatDraft(text = "leftright"))
        composer.field.edit {
            replace(4, 4, "$token $task $token")
            with(composer.review) { transformInput() }
        }
        assertEquals("left⟦masqué 1⟧ $task ⟦masqué 2⟧right", composer.text)
        assertFalse(composer.draft(null).text.contains(token))
        composer.review.include("⟦masqué 2⟧", composer.text)
        assertEquals(
            "left⟦masqué 1⟧ $task ${token}right",
            composer.review.forDelivery(composer.text, composer.text),
        )

        val context = ComposerState(ChatDraft(text = "password=''"))
        context.field.edit {
            replace(length - 1, length - 1, token)
            with(context.review) { transformInput() }
        }
        val outer = hiddenMarker.matchEntire(context.text)!!.value
        assertTrue(context.ready)
        context.review.include(outer, context.text)
        assertEquals("password='$token'", context.review.forDelivery(context.text, context.text))
    }

    @Test
    fun largeQuotedAssignmentsAreHandledWithoutRecursion() {
        val longValue = "x".repeat(45000)
        assertEquals("⟦masqué 0⟧", safeDraftText("password: '$longValue'"))
    }

    @Test
    fun manualPasteWithinQuotedAssignmentKeepsOneReviewAndOnlyTheNewValue() {
        val composer = ComposerState(ChatDraft(text = "password=''"))
        composer.field.edit { selection = TextRange(length - 1) }
        composer.review.hide(composer.field, "example")
        val marker = hiddenMarker.matchEntire(composer.text)!!.value
        assertTrue(composer.ready)
        composer.review.include(marker, composer.text)
        assertEquals(
            "password='example'",
            composer.review.forDelivery(composer.text, composer.text),
        )
        composer.field.edit {
            replace(0, length, "password='$marker'")
            with(composer.review) { transformInput() }
        }
        val outer = hiddenMarker.matchEntire(composer.text)!!.value
        assertNotEquals(marker, outer)
        composer.review.include(outer, composer.text)
        assertEquals(
            "password='$marker'",
            composer.review.forDelivery(composer.text, composer.text),
        )
    }

    @Test
    fun switchingProjectsRevokesConsentAndForgetsTheOriginal() {
        val composer = ComposerState(ChatDraft())
        composer.review.hide(composer.field, "fixture")
        val marker = composer.text
        composer.review.include(marker, marker)
        composer.project = "another"
        composer.project = ""
        assertEquals(marker, composer.review.forDelivery(marker, marker))
        assertFalse(composer.review.canInclude(marker, composer.text))
    }

    @Test
    fun duplicatedMarkerCannotBeIncludedEvenWhenRestored() {
        val composer = ComposerState(ChatDraft())
        composer.review.hide(composer.field, "fixture")
        val marker = composer.text
        composer.review.include(marker, marker)
        composer.field.edit {
            replace(length, length, marker)
            with(composer.review) { transformInput() }
        }
        composer.field.edit {
            replace(0, marker.length, "")
            with(composer.review) { transformInput() }
        }
        assertFalse(composer.review.canInclude(marker, composer.text))
        assertEquals(marker, composer.review.forDelivery(marker, marker))
    }

    @Test
    fun sharedFormatsAndImportSanitization() {
        val corpus = checkNotNull(System.getProperty("cairn.sensitiveTextCorpus"))
        val fixtures = File(corpus).readText()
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
    fun restoringAnOlderEditorDropsUnprotectedTextAndRetryKeys() {
        val token = "ghp_0123456789abcdefghij"
        val editor = TextFieldState("before $token after")
        val field = with(TextFieldState.Saver) { SaverScope { true }.save(editor) }
        val metadata = ChatDraft(submissionKey = token, submissionMovedKey = "before $token")
        val saver = ComposerState.saver(null)
        val restored = checkNotNull(saver.restore(listOf(field, wireJson.encodeToString(metadata))))
        assertEquals("before ⟦masqué 0⟧ after", restored.text)
        assertFalse(restored.review.canInclude("⟦masqué 0⟧", restored.text))
        val saved = with(saver) { SaverScope { true }.save(restored) }
        assertFalse(saved.toString().contains(token))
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
