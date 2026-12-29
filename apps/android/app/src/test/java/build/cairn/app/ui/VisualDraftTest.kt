package build.cairn.app.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import androidx.compose.ui.unit.IntSize
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.runBlocking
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
    fun croppedPreviewsFitBothAxesAtNormalAndMaximumZoom() {
        fun frame(width: Int, height: Int) =
            VisualFrame(Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888))
        val strip = frame(1, 1024)
        assertEquals(IntSize(1, 360), strip.previewExtent(296, 360, 1f))
        assertEquals(IntSize(1, 1440), strip.previewExtent(296, 360, 4f))
        val wide = frame(1024, 1)
        assertEquals(IntSize(296, 1), wide.previewExtent(296, 360, 1f))
        assertEquals(IntSize(1184, 1), wide.previewExtent(296, 360, 4f))
        assertEquals(IntSize(720, 1440), frame(512, 1024).previewExtent(296, 360, 4f))
    }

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
        assertEquals(listOf("A", "B"), draft.frames.map { it.comment })
    }

    @Test
    fun reverseComparisonAndReEditKeepEachCaptionWithItsOwnFlattenedImage() = runBlocking {
        val files = Files(ApplicationProvider.getApplicationContext())
        val image = Bitmap.createBitmap(64, 32, Bitmap.Config.ARGB_8888)
        fun imported(id: String, name: String) =
            DraftAttachment(
                ChatAttachment(
                    id = id,
                    name = name,
                    kind = "image",
                    mediaType = "image/png",
                    size = 1,
                )
            )
        val a = imported("a", "secret-location.jpg")
        val b = imported("b", "capture-0123456789ab.png")
        val draft =
            VisualDraft(
                "chat",
                null,
                pinned = VisualFrame(image, comment = "B", replacing = b),
                current = VisualFrame(image, comment = "A", replacing = a),
            )
        val staged = files.stageVisuals(emptyList(), draft.frames)
        val tray = draft.applyTo(listOf(a, b), staged)
        val nameA = tray.first().attachment.name
        val nameB = tray.last().attachment.name
        assertNotEquals(nameA, nameB)
        assertFalse(nameA.contains("secret"))
        assertNotEquals(b.attachment.name, nameB)
        assertEquals("Avant ($nameB) · B\nAprès ($nameA) · A", draft.caption(staged))
        val edited =
            VisualDraft(
                "chat",
                null,
                current = VisualFrame(image, comment = "B2", replacing = tray.last()),
            )
        val next = files.stageVisuals(listOf(tray.first()), edited.frames)
        val revised = edited.applyTo(tray, next)
        assertEquals(listOf(nameA, nameB), revised.map { it.attachment.name })
        assertNotEquals(tray.last().attachment.id, revised.last().attachment.id)
        assertEquals("Avant ($nameB) · B2", edited.caption(next))
        files.discard(staged + next)
    }
}
