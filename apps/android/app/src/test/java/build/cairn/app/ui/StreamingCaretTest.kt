package build.cairn.app.ui

import android.text.Spanned
import android.text.SpannedString
import android.view.View
import android.view.ViewGroup
import android.view.inspector.WindowInspector
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.dp
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowLooper

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class StreamingCaretTest {
    @get:Rule val compose = createComposeRule()

    private fun views(): List<MarkdownTextView> {
        fun collect(view: View): List<MarkdownTextView> =
            when (view) {
                is MarkdownTextView -> listOf(view)
                is ViewGroup -> (0 until view.childCount).flatMap { collect(view.getChildAt(it)) }
                else -> emptyList()
            }
        return WindowInspector.getGlobalWindowViews().flatMap(::collect)
    }

    /** The system animator duration scale, as the developer options set it. */
    private fun animatorScale(scale: Float) {
        android.animation.ValueAnimator::class
            .java
            .getMethod("setDurationScale", Float::class.javaPrimitiveType)
            .invoke(null, scale)
    }

    private fun reply(streaming: () -> Boolean): MarkdownTextView {
        compose.setContent {
            CairnTheme("dark") { Markdown("Le train reste", streaming = streaming(), reply = true) }
        }
        compose.waitUntil(20000) { views().size == 1 }
        return views().single()
    }

    @Test
    fun `streaming Markdown outside a reply has no caret`() {
        compose.setContent { CairnTheme("dark") { Markdown("Le train reste", streaming = true) } }
        compose.waitUntil(20000) { views().size == 1 }
        compose.runOnIdle { assertEquals(0f, views().single().caretAlpha) }
    }

    @Test
    fun `a streaming reply ends on a caret that fades once it is complete`() {
        var streaming by mutableStateOf(true)
        val view = reply { streaming }
        compose.runOnIdle { assertEquals(1f, view.caretAlpha) }

        // Hold the clocks still: the frame that completes the reply shows the caret fading.
        compose.mainClock.autoAdvance = false
        compose.runOnUiThread {
            streaming = false
            Snapshot.sendApplyNotifications()
        }
        compose.mainClock.advanceTimeByFrame()
        assertTrue("the caret fades rather than vanishing", view.caretFading)
        assertTrue(view.caretAlpha > 0f)
        ShadowLooper.idleMainLooper(CARET_FADE_MS * 2, TimeUnit.MILLISECONDS)
        assertEquals(0f, view.caretAlpha)
    }

    @Test
    fun `a right to left caret sits outside the last glyph and stays in bounds`() {
        val text = "שלום"
        val layout =
            android.text.StaticLayout.Builder.obtain(
                    text,
                    0,
                    text.length,
                    android.text.TextPaint(),
                    300,
                )
                .build()
        val end = layout.getPrimaryHorizontal(text.length)
        assertEquals(end - 5f, caretLeft(layout, text.length, 1f, 0, 300), 0.01f)
        assertEquals(0f, caretLeft(layout, text.length, 1f, 0, 1), 0.01f)
    }

    @Test
    fun `a live completion fades the caret of a reply restored while streaming`() {
        var live = false
        var streaming by mutableStateOf(true)
        compose.setContent {
            CompositionLocalProvider(LocalLiveMoments provides { live }) {
                CairnTheme("dark") { Markdown("Restored", streaming = streaming, reply = true) }
            }
        }
        compose.waitUntil(20000) { views().size == 1 }
        val view = views().single()
        compose.mainClock.autoAdvance = false
        compose.runOnUiThread {
            live = true
            streaming = false
            Snapshot.sendApplyNotifications()
        }
        compose.mainClock.advanceTimeByFrame()
        assertTrue(view.caretFading)
    }

    @Test
    fun `a reply already complete has no caret`() {
        val view = reply { false }
        compose.runOnIdle { assertEquals(0f, view.caretAlpha) }
    }

    @Test
    fun `with animations off the caret leaves at once`() {
        animatorScale(0f)
        try {
            var streaming by mutableStateOf(true)
            val view = reply { streaming }
            compose.runOnIdle { assertEquals(1f, view.caretAlpha) }
            compose.runOnIdle { streaming = false }
            compose.waitForIdle()
            assertEquals(false, view.caretFading)
            assertEquals(0f, view.caretAlpha)
        } finally {
            animatorScale(1f)
        }
    }

    @Test
    fun `a live token cannot animate restored rows before their first render`() {
        val preview = MarkdownVersion("Header", true)
        val restored = preview.next("Header and rows", true, live = false)
        val newer = restored.next("Header and rows plus one", true, live = true)
        assertEquals(false, restored.animatesFrom(preview))
        assertEquals(false, newer.animatesFrom(preview))
        assertTrue(newer.animatesFrom(restored))
        assertTrue(newer.next("Next row", true, live = true).animatesFrom(newer))
    }

    @Test
    fun `table rows from restored history stay in place`() {
        fun row(value: String): List<Spanned> = listOf(SpannedString(value))
        var rows by mutableStateOf(listOf(row("Train"), row("TGV")))
        compose.mainClock.autoAdvance = false
        compose.setContent {
            CompositionLocalProvider(LocalLiveMoments provides { false }) {
                CairnTheme("dark") { ReplyTable(rows, streaming = true) {} }
            }
        }
        compose.mainClock.advanceTimeBy(100)
        compose.runOnUiThread {
            rows = rows + listOf(row("TER"))
            Snapshot.sendApplyNotifications()
        }
        compose.mainClock.advanceTimeByFrame()
        val first = compose.onNodeWithText("TER").getBoundsInRoot().top
        compose.mainClock.advanceTimeBy(300)
        assertEquals(first, compose.onNodeWithText("TER").getBoundsInRoot().top)
    }

    @Test
    fun `a row added to a streaming table fades in as it rises into place`() {
        fun row(vararg cells: String): List<Spanned> = cells.map(::SpannedString)
        var rows by mutableStateOf(listOf(row("Train", "Durée"), row("TGV", "2 h")))
        compose.mainClock.autoAdvance = false
        compose.setContent { CairnTheme("dark") { ReplyTable(rows, streaming = true) {} } }
        compose.mainClock.advanceTimeBy(100)
        compose.waitForIdle()
        val shown = compose.onNodeWithText("TGV").getBoundsInRoot().top

        compose.runOnUiThread {
            rows = rows + listOf(row("TER", "3 h"))
            Snapshot.sendApplyNotifications()
        }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        val rising = compose.onNodeWithText("TER").getBoundsInRoot().top
        assertEquals(
            "rows already shown stay still",
            shown,
            compose.onNodeWithText("TGV").getBoundsInRoot().top,
        )

        compose.mainClock.advanceTimeBy(TABLE_ROW_ARRIVAL_MS * 2L)
        compose.waitForIdle()
        val rest = compose.onNodeWithText("TER").getBoundsInRoot().top
        assertTrue("an added row rises into place: $rising -> $rest", rising - rest in 0.5.dp..4.dp)
    }
}
