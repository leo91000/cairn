package build.cairn.app.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import build.cairn.app.data.*
import java.io.ByteArrayOutputStream
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class VisualDraftTest {
    @Test
    fun redactionIsOpaqueAfterCropAndTheOriginalIsNotRetained() {
        val image = Bitmap.createBitmap(128, 64, Bitmap.Config.ARGB_8888)
        image.eraseColor(Color.BLUE)
        val frame =
            VisualFrame(
                image,
                marks =
                    listOf(
                        VisualMark(VisualTool.Redact, .25f, .25f, .5f, .5f),
                        VisualMark(VisualTool.Crop, .125f, .125f, .625f, .625f),
                    ),
                reference = "private-reference",
            )
        val bytes = ByteArrayOutputStream().also(frame::flatten).toByteArray()
        val copy = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
        assertEquals(64, copy.width)
        assertEquals(32, copy.height)
        assertEquals(Color.BLUE, copy.getPixel(15, 8))
        assertEquals(Color.BLACK, copy.getPixel(16, 8))
        assertEquals(Color.BLACK, copy.getPixel(47, 23))
        assertEquals(Color.BLUE, copy.getPixel(48, 23))
        assertEquals(Color.BLUE, image.getPixel(32, 16))
        assertFalse(bytes.decodeToString().contains("private-reference"))
    }

    @Test
    fun historicalElementUsesTheSmallestRegionAndSurvivesNavigation() {
        val image = Bitmap.createBitmap(128, 64, Bitmap.Config.ARGB_8888)
        val frame =
            VisualFrame(image, listOf(LiveElement(.1f, .1f, .2f, .2f), LiveElement(0f, 0f, 1f, 1f)))
        val marker = requireNotNull(frame.elementAt(.15f, .15f))
        val before = frame.copy(marks = listOf(marker), comment = "A")
        val draft =
            VisualDraft("chat", null, before)
                .pin()
                .copy(current = frame.copy(elements = emptyList(), comment = "B"))
        assertEquals(.1f, draft.pinned!!.marks.single().left)
        assertNull(draft.current!!.elementAt(.15f, .15f))
        assertEquals("Avant · A\nAprès · B", draft.caption())
    }
}
