package build.cairn.app.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ReplyExplorerTest {
    private fun point(id: String, x: Float, y: Float) =
        ExplorerMark(
            Json.parseToJsonElement("""{"id":"$id","shape":"point","color":0,"xy":[$x,$y]}""")
                .jsonObject
        )

    private fun region(id: String) =
        ExplorerMark(
            Json.parseToJsonElement(
                    """{"id":"$id","shape":"region","color":1,"xy":[0.4,0.4,0.6,0.4,0.6,0.6,0.4,0.6]}"""
                )
                .jsonObject
        )

    // A 400 × 200 px map at one pixel per dp; the office's label chip is 60 × 16 px.
    private val frame = MarkFrame(400f, 200f, 1f, mapOf("office" to Size(60f, 16f)))

    /** The map point [dx], [dy] pixels from (0.5, 0.5) at [zoom]. */
    private fun near(dx: Float, dy: Float, zoom: Float = 1f) =
        Offset(0.5f + dx / (400f * zoom), 0.5f + dy / (200f * zoom))

    @Test
    fun `a point or path inside a region wins over the region, as on the web`() {
        val area = region("area")
        val office = point("office", 0.5f, 0.5f)
        val marks = listOf(area, office)
        // Regions come first in the drawing order, like the web's SVG.
        assertEquals("office", nearestMark(marks, near(0f, -19f), 1f, frame)?.id)
        assertEquals("office", nearestMark(marks, near(-20f, 10f), 1f, frame)?.id)
        assertEquals("area", nearestMark(marks, Offset(0.42f, 0.42f), 1f, frame)?.id)
        assertNull(nearestMark(listOf(area), Offset(0.9f, 0.9f), 1f, frame))
    }

    @Test
    fun `a tap on a pin's head or its label selects it, where they are drawn`() {
        val office = point("office", 0.5f, 0.5f)
        // The head stands 19 dp above the coordinate, its tip on it.
        assertEquals(0f, office.hit(near(0f, -19f), 1f, frame)!!, 0.001f)
        assertEquals(0f, office.hit(near(6f, -26f), 1f, frame)!!, 0.001f)
        assertEquals(0f, office.hit(near(0f, -2f), 1f, frame)!!, 0.001f)
        // Just outside the head, within the touch margin; then beyond it.
        assertEquals(4f, office.hit(near(14f, -19f), 1f, frame)!!, 0.001f)
        assertNull(office.hit(near(20f, -19f), 1f, frame))
        assertNull(office.hit(near(0f, -40f), 1f, frame))
        // The label chip spans 6 to 22 dp below the tip and 30 dp on each side.
        assertEquals(0f, office.hit(near(25f, 14f), 1f, frame)!!, 0.001f)
        assertEquals(0f, office.hit(near(-28f, 20f), 1f, frame)!!, 0.001f)
        assertEquals(5f, office.hit(near(35f, 14f), 1f, frame)!!, 0.001f)
        assertNull(office.hit(near(45f, 14f), 1f, frame))
        assertNull(office.hit(near(0f, 35f), 1f, frame))
        // A pin without a measured label is only its pin.
        assertNull(point("bare", 0.5f, 0.5f).hit(near(25f, 14f), 1f, frame))
    }

    @Test
    fun `a zoomed map taps pins at their on-screen size`() {
        val office = point("office", 0.5f, 0.5f)
        for (zoom in listOf(1f, 2f, 4f)) {
            assertEquals(0f, office.hit(near(0f, -19f, zoom), zoom, frame)!!, 0.001f)
            assertEquals(0f, office.hit(near(25f, 14f, zoom), zoom, frame)!!, 0.001f)
            assertNull(office.hit(near(45f, 14f, zoom), zoom, frame))
        }
    }

    @Test
    fun `the nearest pin wins, and the one drawn last among equals`() {
        val wide = MarkFrame(1000f, 500f, 1f)
        val a = point("a", 0.5f, 0.5f)
        val b = point("b", 0.53f, 0.5f)
        fun at(dx: Float) = Offset(0.5f + dx / 1000f, 0.5f - 19f / 500f)
        // 30 px apart: a tap between their heads goes to the nearer one.
        assertEquals(4f, a.hit(at(14f), 1f, wide)!!, 0.001f)
        assertEquals(6f, b.hit(at(14f), 1f, wide)!!, 0.001f)
        assertEquals("a", nearestMark(listOf(a, b), at(14f), 1f, wide)?.id)
        assertEquals("b", nearestMark(listOf(a, b), at(17f), 1f, wide)?.id)
        // Overlapping heads both contain the tap: the pin on top wins.
        val c = point("c", 0.505f, 0.5f)
        assertEquals("c", nearestMark(listOf(a, c), at(2f), 1f, wide)?.id)
        assertEquals("a", nearestMark(listOf(c, a), at(2f), 1f, wide)?.id)
    }

    @Test
    fun `edge pin labels stay inside a 320 dp map with their halo and match hit tests`() {
        val canvasWidth = 272f
        val chipWidth = 158f
        val leftTip = 50f
        val left = pinChipLeft(leftTip, chipWidth, canvasWidth, 1f)
        // Leaves 5 dp margin so the 4 dp selection halo stays inside [0, canvasWidth].
        assertEquals(5f, left, 0.001f)
        assertTrue(left - 4f >= 0f)
        val rightTip = 222f
        val right = pinChipLeft(rightTip, chipWidth, canvasWidth, 1f)
        assertEquals(canvasWidth - chipWidth - 5f, right, 0.001f)
        assertTrue(right + chipWidth + 4f <= canvasWidth)
        // An offscreen zoomed pin does not pin its label to the visible edge.
        assertEquals(-200f - chipWidth / 2f, pinChipLeft(-200f, chipWidth, canvasWidth, 1f), 0.001f)

        val edge = point("edge", 0.07f, 0.5f)
        val clamped =
            MarkFrame(
                200f,
                100f,
                1f,
                mapOf("edge" to Size(chipWidth, 16f)),
                mapOf("edge" to (left - leftTip)),
            )
        // Tapping near the right end of the clamped label (dx = +100 dp from tip) hits it.
        val tapRight = Offset(0.07f + 100f / 200f, 0.5f + 14f / 100f)
        assertEquals(0f, edge.hit(tapRight, 1f, clamped)!!, 0.001f)
        // Tapping left of the clamped label (beyond slop) misses.
        val tapMissed = Offset(0.07f - 60f / 200f, 0.5f + 14f / 100f)
        assertNull(edge.hit(tapMissed, 1f, clamped))
    }

    @Test
    fun `the measure pill rounds the distance`() {
        assertEquals("344", explorerDistance(343.556123))
        assertEquals("100", explorerDistance(99.96))
        assertEquals("12,3", explorerDistance(12.34))
        assertEquals("5", explorerDistance(5.0))
    }

    @Test
    fun `series colours stand out from the map and carry readable text`() {
        fun contrast(a: Color, b: Color): Float {
            val (light, dark) = listOf(a.luminance(), b.luminance()).sortedDescending()
            return (light + 0.05f) / (dark + 0.05f)
        }
        for ((series, on, backgrounds) in
            listOf(
                Triple(
                    LightSeries,
                    LightOnSeries,
                    listOf(CairnLightColors.surfaceContainer, Color(0xFFDCEBF5)),
                ),
                Triple(
                    DarkSeries,
                    DarkOnSeries,
                    listOf(CairnDarkColors.surfaceContainer, Color(0xFF172A3B)),
                ),
            )) {
            series.forEachIndexed { i, color ->
                for (background in backgrounds) assertTrue(
                    "series $i on $background",
                    contrast(color, background) >= 3f,
                )
                assertTrue("text on series $i", contrast(on[i], color) >= 4.5f)
            }
        }
    }
}
