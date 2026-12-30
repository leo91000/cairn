package build.cairn.app.data

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import java.io.OutputStream
import kotlin.math.ceil
import kotlin.math.floor
import kotlinx.serialization.Serializable

@Serializable
internal data class LiveElement(val x: Float, val y: Float, val width: Float, val height: Float) {
    fun contains(px: Float, py: Float) = px >= x && px < x + width && py >= y && py < y + height
}

internal enum class VisualTool {
    Outline,
    Redact,
    Element,
    Crop,
    Pan,
}

/** Normalized to the immutable historical frame, independent of screen zoom or rotation. */
internal data class VisualMark(
    val tool: VisualTool,
    val left: Float,
    val top: Float,
    val right: Float,
    val bottom: Float,
) {
    fun bounds(width: Int, height: Int): Rect {
        val x1 = floor(left.coerceIn(0f, 1f) * width).toInt()
        val x2 = ceil(right.coerceIn(0f, 1f) * width).toInt()
        val y1 = floor(top.coerceIn(0f, 1f) * height).toInt()
        val y2 = ceil(bottom.coerceIn(0f, 1f) * height).toInt()
        return Rect(x1, y1, x2, y2)
    }

    fun draw(canvas: Canvas, width: Int, height: Int) {
        val box = bounds(width, height)
        if (box.isEmpty) return
        val paint = Paint()
        if (tool == VisualTool.Redact) {
            paint.style = Paint.Style.FILL
            paint.color = Color.BLACK
        } else {
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = maxOf(2f, minOf(width, height) / 160f)
            paint.color = Color.rgb(235, 38, 72)
        }
        canvas.drawRect(box, paint)
    }
}

internal data class VisualFrame(
    val source: Bitmap,
    val elements: List<LiveElement> = emptyList(),
    val marks: List<VisualMark> = emptyList(),
    val comment: String = "",
    val reference: String? = null,
    val replacing: DraftAttachment? = null,
) {
    val width
        get() = source.width

    val height
        get() = source.height

    val dimensions
        get() = "$width × $height"

    val crop
        get() = marks.lastOrNull { it.tool == VisualTool.Crop }?.bounds(width, height)

    val framing
        get() = crop ?: Rect(0, 0, width, height)

    fun elementAt(x: Float, y: Float) =
        elements
            .firstOrNull { it.contains(x, y) }
            ?.let {
                VisualMark(VisualTool.Element, it.x, it.y, it.x + it.width, it.y + it.height)
            }

    /** Preview and export share the exact same painting order and integer redaction bounds. */
    fun draw(canvas: Canvas, pending: VisualMark? = null, preview: Boolean = true) {
        canvas.drawBitmap(source, null, RectF(0f, 0f, width.toFloat(), height.toFloat()), null)
        marks.filter { it.tool != VisualTool.Crop }.forEach { it.draw(canvas, width, height) }
        if (preview) {
            val selection =
                if (pending?.tool == VisualTool.Crop) pending.bounds(width, height) else crop
            if (selection != null) {
                canvas.save()
                canvas.clipOutRect(selection)
                canvas.drawColor(Color.argb(175, 0, 0, 0))
                canvas.restore()
            }
            if (pending != null && pending.tool != VisualTool.Crop)
                pending.draw(canvas, width, height)
        }
    }

    fun flatten(output: OutputStream) {
        // Fresh pixels only. Never copy EXIF, filenames, URLs, element data or the source file.
        val selected = framing
        val image =
            Bitmap.createBitmap(selected.width(), selected.height(), Bitmap.Config.ARGB_8888)
        try {
            val canvas = Canvas(image)
            canvas.translate(-selected.left.toFloat(), -selected.top.toFloat())
            draw(canvas, preview = false)
            check(image.compress(Bitmap.CompressFormat.PNG, 100, output))
        } finally {
            image.recycle()
        }
    }
}

internal data class VisualDraft(
    val draftKey: String,
    val editing: String?,
    val current: VisualFrame? = null,
    val pinned: VisualFrame? = null,
) {
    val frames
        get() = listOfNotNull(pinned, current)

    val originals
        get() = frames.mapNotNull { it.replacing }

    fun pin() = copy(pinned = requireNotNull(current), current = null)

    fun reopen() = copy(current = pinned, pinned = null)

    fun caption(staged: List<DraftAttachment>) =
        frames
            .zip(staged)
            .mapNotNull { (frame, file) ->
                val label = "${checkNotNull(file.visualRole).caption} (${file.attachment.name})"
                val comment = protectedComment(frame.comment.trim())
                when {
                    comment.isNotEmpty() -> "$label · $comment"
                    staged.size == 2 -> label
                    else -> null
                }
            }
            .joinToString("\n")

    /** Keep tray order even when the comparison starts with the second attachment. */
    fun applyTo(
        initial: List<DraftAttachment>,
        staged: List<DraftAttachment>,
    ): List<DraftAttachment> {
        val changed = frames.zip(staged)
        return initial.map { entry ->
            changed.find { it.first.replacing == entry }?.second ?: entry
        } + changed.filter { it.first.replacing == null }.map { it.second }
    }
}
