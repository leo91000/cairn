package build.cairn.app.ui

import android.app.Application
import android.content.ContentProvider
import android.content.ContentValues
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.ui.unit.IntSize
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import java.io.ByteArrayOutputStream
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowContentResolver

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class VisualDraftTest {
    class Imports : ContentProvider() {
        override fun onCreate() = true

        override fun getType(uri: Uri) = uri.getQueryParameter("type")

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ) =
            MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)).apply {
                addRow(arrayOf(uri.lastPathSegment, null))
            }

        override fun insert(uri: Uri, values: ContentValues?): Uri? = null

        override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0
    }

    @Test
    fun unknownProviderTypesUseTheImageNameOrClipboardHintAndStillRequireDecoding() = runBlocking {
        val app = ApplicationProvider.getApplicationContext<Application>()
        val files = Files(app)
        val provider = Robolectric.buildContentProvider(Imports::class.java).create().get()
        ShadowContentResolver.registerProviderInternal("imports", provider)
        val bitmap = Bitmap.createBitmap(12, 8, Bitmap.Config.ARGB_8888)
        val png =
            ByteArrayOutputStream()
                .also { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
                .toByteArray()

        suspend fun stage(
            name: String,
            mime: String?,
            pasted: String? = null,
            bytes: ByteArray = png,
        ): DraftAttachment {
            val uri =
                Uri.Builder()
                    .scheme("content")
                    .authority("imports")
                    .appendPath(name)
                    .apply { if (mime != null) appendQueryParameter("type", mime) }
                    .build()
            shadowOf(app.contentResolver).registerInputStreamSupplier(uri) { bytes.inputStream() }
            return files.stage(uri, pasted)
        }

        val generic = "application/octet-stream"
        val missing = stage("Name.PnG", null)
        val blank = stage("blank.png", "  ")
        val unknown = stage("generic.PNG", " Application/Octet-Stream ; x=1")
        val pasted = stage("pasted", generic, "Image/PNG; x=1")
        val explicit = stage("text.png", "text/plain", "image/png")
        val corrupt = stage("broken.png", generic, bytes = byteArrayOf(1, 2))
        val images = listOf(missing, blank, unknown, pasted)
        assertEquals("Name.PnG", missing.attachment.name)
        assertEquals(generic, missing.attachment.mediaType)
        assertEquals("image/png", pasted.attachment.mediaType)
        assertEquals("text/plain", explicit.attachment.mediaType)
        assertFalse(explicit.editableImage)
        for (image in images) {
            assertEquals("image", image.attachment.kind)
            assertTrue(image.editableImage)
            assertFalse(image.copy(uploadAttempted = true).editableImage)
            assertFalse(
                image.copy(attachment = image.attachment.copy(chatId = "sent")).editableImage
            )
            val actual = File(checkNotNull(image.localPath)).readBytes()
            assertArrayEquals(png, actual)
            assertEquals(12, decodeFrame(actual).width)
        }
        assertThrows(IllegalArgumentException::class.java) {
            decodeFrame(File(checkNotNull(corrupt.localPath)).readBytes())
        }
        files.discard(images + explicit + corrupt)
    }

    @Test
    fun annotationCandidatesUseNarrowExtensionsAndTheirFullImageMosaicPositions() {
        fun local(name: String) =
            DraftAttachment(ChatAttachment(id = name, name = name), localPath = name)
        val names = listOf("a.JpG", "b.jPeg", "c.WEBP", "d.gif", "e.png")
        assertTrue(names.all { local(it).editableImage })
        assertFalse(
            listOf("file", "a.svg", ".png", "fake.png.txt", "a.bmp").any { local(it).editableImage }
        )
        val first = local("a.PNG")
        val second = local("b.jpg")
        val reused =
            DraftAttachment(ChatAttachment(id = "prior", name = "old.gif", chatId = "sent"))
        val attempted = local("c.WEBP").copy(uploadAttempted = true)
        val tray = listOf(local("doc.pdf"), reused, first, attempted, local("notes.txt"), second)
        val composer = ComposerState(ChatDraft(attachments = tray))
        assertEquals(listOf(first, second), composer.imagesForAnnotation(null))
        val pinned =
            VisualFrame(Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888), replacing = first)
        assertEquals(
            listOf(second),
            composer.imagesForAnnotation(VisualDraft("chat", null, pinned = pinned)),
        )
        assertEquals(2, composer.imageOrdinal(first))
        assertEquals(4, composer.imageOrdinal(second))
    }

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
