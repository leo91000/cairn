@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

// Small shared outline family, with native 48 dp targets and accessible labels.
internal object CairnIcons {
    private fun line(name: String, draw: PathBuilder.() -> Unit) =
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
            .apply {
                path(
                    fill = null,
                    stroke = SolidColor(Color.Black),
                    strokeLineWidth = 1.8f,
                    strokeLineCap = StrokeCap.Round,
                    strokeLineJoin = StrokeJoin.Round,
                    pathBuilder = draw,
                )
            }
            .build()

    val Chat =
        line("Chat") {
            moveTo(5f, 4f)
            lineTo(19f, 4f)
            quadTo(21f, 4f, 21f, 6f)
            lineTo(21f, 16f)
            quadTo(21f, 18f, 19f, 18f)
            lineTo(8f, 18f)
            lineTo(3f, 21f)
            lineTo(3f, 6f)
            quadTo(3f, 4f, 5f, 4f)
        }
    /** A speech bubble with quotation marks: a question about part of a reply. */
    val SideQuestion =
        line("SideQuestion") {
            moveTo(5f, 4f)
            lineTo(19f, 4f)
            quadTo(21f, 4f, 21f, 6f)
            lineTo(21f, 16f)
            quadTo(21f, 18f, 19f, 18f)
            lineTo(8f, 18f)
            lineTo(3f, 21f)
            lineTo(3f, 6f)
            quadTo(3f, 4f, 5f, 4f)
            moveTo(9.5f, 8f)
            lineTo(9.5f, 10.5f)
            quadTo(9.5f, 12.5f, 7.5f, 13f)
            moveTo(15.5f, 8f)
            lineTo(15.5f, 10.5f)
            quadTo(15.5f, 12.5f, 13.5f, 13f)
        }
    val Book =
        line("Book") {
            moveTo(12f, 7f)
            quadTo(12f, 3f, 8f, 3f)
            lineTo(3f, 3f)
            lineTo(3f, 18f)
            lineTo(9f, 18f)
            quadTo(12f, 18f, 12f, 21f)
            quadTo(12f, 18f, 15f, 18f)
            lineTo(21f, 18f)
            lineTo(21f, 3f)
            lineTo(16f, 3f)
            quadTo(12f, 3f, 12f, 7f)
            lineTo(12f, 21f)
        }
    val Tasks =
        line("Tasks") {
            moveTo(9f, 5f)
            lineTo(21f, 5f)
            moveTo(9f, 12f)
            lineTo(21f, 12f)
            moveTo(9f, 19f)
            lineTo(21f, 19f)
            moveTo(2f, 5f)
            lineTo(4f, 7f)
            lineTo(7f, 3f)
            moveTo(2f, 12f)
            lineTo(4f, 14f)
            lineTo(7f, 10f)
            moveTo(3f, 19f)
            lineTo(5f, 19f)
        }
    val File =
        line("File") {
            moveTo(14f, 3f)
            lineTo(5f, 3f)
            lineTo(5f, 21f)
            lineTo(19f, 21f)
            lineTo(19f, 8f)
            lineTo(14f, 3f)
            lineTo(14f, 8f)
            lineTo(19f, 8f)
            moveTo(9f, 13f)
            lineTo(15f, 13f)
            moveTo(9f, 17f)
            lineTo(13f, 17f)
        }
    val Layers =
        line("Layers") {
            moveTo(3f, 7f)
            lineTo(12f, 3f)
            lineTo(21f, 7f)
            lineTo(12f, 11f)
            close()
            moveTo(3f, 12f)
            lineTo(12f, 16f)
            lineTo(21f, 12f)
            moveTo(3f, 17f)
            lineTo(12f, 21f)
            lineTo(21f, 17f)
        }
    val Down =
        line("Down") {
            moveTo(6f, 9f)
            lineTo(12f, 15f)
            lineTo(18f, 9f)
        }
    val Left =
        line("Left") {
            moveTo(15f, 6f)
            lineTo(9f, 12f)
            lineTo(15f, 18f)
        }
    val Right =
        line("Right") {
            moveTo(9f, 6f)
            lineTo(15f, 12f)
            lineTo(9f, 18f)
        }
    val Up =
        line("Send") {
            moveTo(12f, 19f)
            lineTo(12f, 5f)
            moveTo(6f, 11f)
            lineTo(12f, 5f)
            lineTo(18f, 11f)
        }
    val Bottom =
        line("Latest") {
            moveTo(12f, 5f)
            lineTo(12f, 19f)
            moveTo(6f, 13f)
            lineTo(12f, 19f)
            lineTo(18f, 13f)
        }
    val Pause =
        line("Pause") {
            moveTo(8f, 5f)
            lineTo(8f, 19f)
            moveTo(16f, 5f)
            lineTo(16f, 19f)
        }

    private fun PathBuilder.ring() {
        moveTo(12f, 3f)
        arcTo(9f, 9f, 0f, true, true, 11.99f, 3f)
    }

    // The Fil's status marks: one glyph per row in place of a repeated status word.
    val Circle = line("Circle") { ring() }
    val Target =
        line("Target") {
            ring()
            moveTo(12f, 8f)
            arcTo(4f, 4f, 0f, true, true, 11.99f, 8f)
        }
    val CircleCheck =
        line("CircleCheck") {
            ring()
            moveTo(8.5f, 12.2f)
            lineTo(11f, 14.7f)
            lineTo(15.7f, 9.5f)
        }
    val Info =
        line("Info") {
            ring()
            moveTo(12f, 11f)
            lineTo(12f, 16f)
            moveTo(12f, 8f)
            lineTo(12f, 8.01f)
        }
    val CircleX =
        line("CircleX") {
            ring()
            moveTo(9.2f, 9.2f)
            lineTo(14.8f, 14.8f)
            moveTo(14.8f, 9.2f)
            lineTo(9.2f, 14.8f)
        }
    val CirclePause =
        line("CirclePause") {
            ring()
            moveTo(10f, 9f)
            lineTo(10f, 15f)
            moveTo(14f, 9f)
            lineTo(14f, 15f)
        }
    val CircleAlert =
        line("CircleAlert") {
            ring()
            moveTo(12f, 8f)
            lineTo(12f, 12.5f)
            moveTo(12f, 16f)
            lineTo(12f, 16.1f)
        }
    val CircleProgress =
        line("CircleProgress") {
            moveTo(12f, 3f)
            arcTo(9f, 9f, 0f, true, true, 3f, 12f)
        }
    val Steer =
        line("Steer") {
            moveTo(13f, 2f)
            lineTo(4f, 14f)
            lineTo(11f, 14f)
            lineTo(10f, 22f)
            lineTo(20f, 10f)
            lineTo(13f, 10f)
            close()
        }
    val Stop =
        line("Stop") {
            moveTo(6f, 6f)
            lineTo(18f, 6f)
            lineTo(18f, 18f)
            lineTo(6f, 18f)
            close()
        }
    val Tune =
        line("Tune") {
            moveTo(4f, 7f)
            lineTo(8f, 7f)
            moveTo(12f, 7f)
            lineTo(20f, 7f)
            moveTo(10f, 4f)
            lineTo(10f, 10f)
            moveTo(4f, 17f)
            lineTo(12f, 17f)
            moveTo(16f, 17f)
            lineTo(20f, 17f)
            moveTo(14f, 14f)
            lineTo(14f, 20f)
        }
    val Terminal =
        line("Terminal") {
            moveTo(4f, 6f)
            lineTo(10f, 12f)
            lineTo(4f, 18f)
            moveTo(13f, 18f)
            lineTo(20f, 18f)
        }
    val Download =
        line("Download") {
            moveTo(12f, 3f)
            lineTo(12f, 15f)
            moveTo(7f, 10f)
            lineTo(12f, 15f)
            lineTo(17f, 10f)
            moveTo(4f, 16f)
            lineTo(4f, 21f)
            lineTo(20f, 21f)
            lineTo(20f, 16f)
        }
    val External =
        line("External") {
            moveTo(14f, 3f)
            lineTo(21f, 3f)
            lineTo(21f, 10f)
            moveTo(21f, 3f)
            lineTo(10f, 14f)
            moveTo(10f, 5f)
            lineTo(4f, 5f)
            lineTo(4f, 21f)
            lineTo(19f, 21f)
            lineTo(19f, 15f)
        }
    // "Signal" navigation and action icons.
    val Home =
        line("Fil") {
            moveTo(4f, 11f)
            lineTo(12f, 4f)
            lineTo(20f, 11f)
            lineTo(20f, 20f)
            lineTo(14.5f, 20f)
            lineTo(14.5f, 14f)
            lineTo(9.5f, 14f)
            lineTo(9.5f, 20f)
            lineTo(4f, 20f)
            close()
        }
    val Orbit =
        line("Activité") {
            moveTo(12f, 3f)
            arcTo(9f, 9f, 0f, true, true, 3f, 12f)
            moveTo(12f, 8f)
            arcTo(4f, 4f, 0f, true, true, 8f, 12f)
            moveTo(12f, 12f)
            lineTo(19f, 5f)
            moveTo(15.5f, 4.5f)
            lineTo(19.5f, 4.5f)
            lineTo(19.5f, 8.5f)
        }
    val Grid =
        line("Réglages") {
            moveTo(4f, 4f)
            lineTo(10f, 4f)
            lineTo(10f, 10f)
            lineTo(4f, 10f)
            close()
            moveTo(14f, 4f)
            lineTo(20f, 4f)
            lineTo(20f, 10f)
            lineTo(14f, 10f)
            close()
            moveTo(4f, 14f)
            lineTo(10f, 14f)
            lineTo(10f, 20f)
            lineTo(4f, 20f)
            close()
            moveTo(17f, 14f)
            lineTo(17f, 20f)
            moveTo(14f, 17f)
            lineTo(20f, 17f)
        }
    val Plus =
        SignalIcons.line("Plus", 2.2f) {
            moveTo(12f, 5f)
            lineTo(12f, 19f)
            moveTo(5f, 12f)
            lineTo(19f, 12f)
        }
    val Search =
        line("Search") {
            moveTo(11f, 4f)
            arcTo(7f, 7f, 0f, true, true, 10.99f, 4f)
            moveTo(16f, 16f)
            lineTo(20.5f, 20.5f)
        }
    val Retry =
        line("Retry") {
            moveTo(19.5f, 12f)
            arcTo(7.5f, 7.5f, 0f, true, true, 17f, 6.4f)
            moveTo(17.5f, 3f)
            lineTo(17.5f, 7f)
            lineTo(13.5f, 7f)
        }
    val Calendar =
        line("Calendar") {
            moveTo(4f, 5f)
            lineTo(20f, 5f)
            lineTo(20f, 20f)
            lineTo(4f, 20f)
            close()
            moveTo(4f, 10f)
            lineTo(20f, 10f)
            moveTo(8f, 3f)
            lineTo(8f, 7f)
            moveTo(16f, 3f)
            lineTo(16f, 7f)
            moveTo(8f, 15f)
            lineTo(11f, 15f)
        }
    val Clock =
        line("Clock") {
            moveTo(12f, 3.5f)
            arcTo(8.5f, 8.5f, 0f, true, true, 11.99f, 3.5f)
            moveTo(12f, 7.5f)
            lineTo(12f, 12f)
            lineTo(15f, 14f)
        }
    val Hourglass =
        line("Hourglass") {
            moveTo(5f, 2.5f)
            lineTo(19f, 2.5f)
            moveTo(5f, 21.5f)
            lineTo(19f, 21.5f)
            moveTo(7f, 2.5f)
            lineTo(7f, 6.5f)
            lineTo(12f, 12f)
            lineTo(7f, 17.5f)
            lineTo(7f, 21.5f)
            moveTo(17f, 2.5f)
            lineTo(17f, 6.5f)
            lineTo(12f, 12f)
            lineTo(17f, 17.5f)
            lineTo(17f, 21.5f)
        }
    val Workflow =
        line("Workflow") {
            moveTo(5f, 3f)
            lineTo(9f, 3f)
            quadTo(11f, 3f, 11f, 5f)
            lineTo(11f, 9f)
            quadTo(11f, 11f, 9f, 11f)
            lineTo(5f, 11f)
            quadTo(3f, 11f, 3f, 9f)
            lineTo(3f, 5f)
            quadTo(3f, 3f, 5f, 3f)
            moveTo(15f, 13f)
            lineTo(19f, 13f)
            quadTo(21f, 13f, 21f, 15f)
            lineTo(21f, 19f)
            quadTo(21f, 21f, 19f, 21f)
            lineTo(15f, 21f)
            quadTo(13f, 21f, 13f, 19f)
            lineTo(13f, 15f)
            quadTo(13f, 13f, 15f, 13f)
            moveTo(7f, 11f)
            lineTo(7f, 15f)
            quadTo(7f, 17f, 9f, 17f)
            lineTo(13f, 17f)
        }
    val Play =
        SignalIcons.solid("Play") {
            moveTo(8f, 5.5f)
            lineTo(18.5f, 12f)
            lineTo(8f, 18.5f)
            close()
        }
    val StopSolid =
        SignalIcons.solid("Stop") {
            moveTo(7f, 7f)
            lineTo(17f, 7f)
            lineTo(17f, 17f)
            lineTo(7f, 17f)
            close()
        }
    val Pencil =
        line("Edit") {
            moveTo(4f, 20f)
            lineTo(8f, 19f)
            lineTo(19f, 8f)
            lineTo(16f, 5f)
            lineTo(5f, 16f)
            close()
        }
    val Gear =
        line("Settings") {
            moveTo(12f, 9f)
            arcTo(3f, 3f, 0f, true, true, 11.99f, 9f)
            moveTo(19.4f, 15f)
            curveTo(19.2f, 15.6f, 19.3f, 16.3f, 19.8f, 16.8f)
            lineTo(19.85f, 16.85f)
            arcTo(2f, 2f, 0f, true, true, 17.02f, 19.68f)
            lineTo(16.97f, 19.63f)
            curveTo(16.47f, 19.13f, 15.77f, 19.03f, 15.17f, 19.28f)
            curveTo(14.57f, 19.53f, 14.17f, 20.11f, 14.17f, 20.76f)
            lineTo(14.17f, 21f)
            arcTo(2f, 2f, 0f, true, true, 10.17f, 21f)
            lineTo(10.17f, 20.91f)
            curveTo(10.14f, 20.23f, 9.72f, 19.63f, 9.09f, 19.37f)
            curveTo(8.46f, 19.11f, 7.74f, 19.23f, 7.24f, 19.72f)
            lineTo(7.18f, 19.78f)
            arcTo(2f, 2f, 0f, true, true, 4.35f, 16.95f)
            lineTo(4.41f, 16.89f)
            curveTo(4.9f, 16.39f, 5.01f, 15.67f, 4.76f, 15.05f)
            curveTo(4.5f, 14.43f, 3.91f, 14.02f, 3.24f, 14f)
            lineTo(3f, 14f)
            arcTo(2f, 2f, 0f, true, true, 3f, 10f)
            lineTo(3.09f, 10f)
            curveTo(3.77f, 9.97f, 4.37f, 9.55f, 4.63f, 8.92f)
            curveTo(4.89f, 8.29f, 4.77f, 7.57f, 4.28f, 7.07f)
            lineTo(4.22f, 7.01f)
            arcTo(2f, 2f, 0f, true, true, 7.05f, 4.18f)
            lineTo(7.11f, 4.24f)
            curveTo(7.61f, 4.73f, 8.33f, 4.84f, 8.95f, 4.59f)
            curveTo(9.57f, 4.33f, 9.98f, 3.74f, 10f, 3.07f)
            lineTo(10f, 3f)
            arcTo(2f, 2f, 0f, true, true, 14f, 3f)
            lineTo(14f, 3.09f)
            curveTo(14.03f, 3.77f, 14.45f, 4.37f, 15.08f, 4.63f)
            curveTo(15.71f, 4.89f, 16.43f, 4.77f, 16.93f, 4.28f)
            lineTo(16.99f, 4.22f)
            arcTo(2f, 2f, 0f, true, true, 19.82f, 7.05f)
            lineTo(19.76f, 7.11f)
            curveTo(19.27f, 7.61f, 19.16f, 8.33f, 19.41f, 8.95f)
            curveTo(19.67f, 9.57f, 20.26f, 9.98f, 20.93f, 10f)
            lineTo(21f, 10f)
            arcTo(2f, 2f, 0f, true, true, 21f, 14f)
            lineTo(20.91f, 14f)
            curveTo(20.25f, 14.03f, 19.66f, 14.41f, 19.4f, 15f)
            close()
        }
    val Bolt =
        line("Bolt") {
            moveTo(13f, 2.5f)
            lineTo(4.5f, 13.5f)
            lineTo(11f, 13.5f)
            lineTo(10f, 21.5f)
            lineTo(19.5f, 10.5f)
            lineTo(13f, 10.5f)
            close()
        }
    val Hub =
        line("Hub") {
            moveTo(12f, 2.5f)
            arcTo(2.5f, 2.5f, 0f, true, true, 11.99f, 2.5f)
            moveTo(5f, 15.5f)
            arcTo(2.5f, 2.5f, 0f, true, true, 4.99f, 15.5f)
            moveTo(19f, 15.5f)
            arcTo(2.5f, 2.5f, 0f, true, true, 18.99f, 15.5f)
            moveTo(10.8f, 7.2f)
            lineTo(6.2f, 15.8f)
            moveTo(13.2f, 7.2f)
            lineTo(17.8f, 15.8f)
            moveTo(7.5f, 18f)
            lineTo(16.5f, 18f)
        }
    val Server =
        line("Server") {
            moveTo(5f, 4f)
            lineTo(19f, 4f)
            quadTo(21f, 4f, 21f, 6f)
            lineTo(21f, 8.5f)
            quadTo(21f, 10.5f, 19f, 10.5f)
            lineTo(5f, 10.5f)
            quadTo(3f, 10.5f, 3f, 8.5f)
            lineTo(3f, 6f)
            quadTo(3f, 4f, 5f, 4f)
            moveTo(5f, 13.5f)
            lineTo(19f, 13.5f)
            quadTo(21f, 13.5f, 21f, 15.5f)
            lineTo(21f, 18f)
            quadTo(21f, 20f, 19f, 20f)
            lineTo(5f, 20f)
            quadTo(3f, 20f, 3f, 18f)
            lineTo(3f, 15.5f)
            quadTo(3f, 13.5f, 5f, 13.5f)
            moveTo(7f, 7.25f)
            lineTo(7.2f, 7.25f)
            moveTo(7f, 16.75f)
            lineTo(7.2f, 16.75f)
        }
    val History =
        line("History") {
            moveTo(3.5f, 12f)
            arcTo(8.5f, 8.5f, 0f, true, false, 6f, 5.8f)
            lineTo(3.5f, 8f)
            moveTo(3.5f, 3.5f)
            lineTo(3.5f, 8f)
            lineTo(8f, 8f)
            moveTo(12f, 7.5f)
            lineTo(12f, 12f)
            lineTo(15f, 14f)
        }
    val Bell =
        line("Bell") {
            moveTo(6f, 9f)
            arcTo(6f, 6f, 0f, true, true, 18f, 9f)
            curveTo(18f, 14f, 20f, 15.5f, 20f, 15.5f)
            lineTo(4f, 15.5f)
            curveTo(4f, 15.5f, 6f, 14f, 6f, 9f)
            moveTo(10f, 19f)
            arcTo(2f, 2f, 0f, false, false, 14f, 19f)
        }
    val Contrast =
        line("Contrast") {
            moveTo(12f, 3f)
            arcTo(9f, 9f, 0f, true, true, 11.99f, 3f)
            moveTo(12f, 3f)
            lineTo(12f, 21f)
            moveTo(12f, 7.5f)
            lineTo(16.5f, 12f)
            moveTo(12f, 12f)
            lineTo(17.5f, 17.5f)
        }
    val DeviceUpdate =
        line("DeviceUpdate") {
            moveTo(8f, 2.5f)
            lineTo(16f, 2.5f)
            quadTo(18f, 2.5f, 18f, 4.5f)
            lineTo(18f, 19.5f)
            quadTo(18f, 21.5f, 16f, 21.5f)
            lineTo(8f, 21.5f)
            quadTo(6f, 21.5f, 6f, 19.5f)
            lineTo(6f, 4.5f)
            quadTo(6f, 2.5f, 8f, 2.5f)
            moveTo(10f, 18f)
            lineTo(14f, 18f)
            moveTo(12f, 7.5f)
            lineTo(12f, 13.5f)
            moveTo(9.5f, 11f)
            lineTo(12f, 13.5f)
            lineTo(14.5f, 11f)
        }
    val Logout =
        line("Logout") {
            moveTo(9f, 20f)
            lineTo(5f, 20f)
            quadTo(3.5f, 20f, 3.5f, 18.5f)
            lineTo(3.5f, 5.5f)
            quadTo(3.5f, 4f, 5f, 4f)
            lineTo(9f, 4f)
            moveTo(15.5f, 16.5f)
            lineTo(20f, 12f)
            lineTo(15.5f, 7.5f)
            moveTo(20f, 12f)
            lineTo(9f, 12f)
        }
    val Key =
        line("Key") {
            moveTo(8f, 11f)
            arcTo(4f, 4f, 0f, true, true, 7.99f, 11f)
            moveTo(11.5f, 13f)
            lineTo(20f, 13f)
            lineTo(20f, 16f)
            moveTo(16.5f, 13f)
            lineTo(16.5f, 15.5f)
        }
    val Shield =
        line("Authorize") {
            moveTo(12f, 3f)
            lineTo(19.5f, 6f)
            lineTo(19.5f, 12f)
            quadTo(19.5f, 18f, 12f, 21f)
            quadTo(4.5f, 18f, 4.5f, 12f)
            lineTo(4.5f, 6f)
            close()
            moveTo(9f, 12f)
            lineTo(11f, 14f)
            lineTo(15f, 10f)
        }
    val Log =
        line("Journal") {
            moveTo(8f, 6f)
            lineTo(20f, 6f)
            moveTo(8f, 12f)
            lineTo(20f, 12f)
            moveTo(8f, 18f)
            lineTo(20f, 18f)
            moveTo(4f, 6f)
            lineTo(4.2f, 6f)
            moveTo(4f, 12f)
            lineTo(4.2f, 12f)
            moveTo(4f, 18f)
            lineTo(4.2f, 18f)
        }
    val Spark =
        line("Skill") {
            moveTo(12f, 3f)
            quadTo(13f, 11f, 21f, 12f)
            quadTo(13f, 13f, 12f, 21f)
            quadTo(11f, 13f, 3f, 12f)
            quadTo(11f, 11f, 12f, 3f)
        }
    val Folder =
        line("Project") {
            moveTo(3f, 6f)
            lineTo(10f, 6f)
            lineTo(12f, 8.5f)
            lineTo(21f, 8.5f)
            lineTo(21f, 19f)
            lineTo(3f, 19f)
            close()
        }
    val Plug =
        line("Plug") {
            moveTo(9f, 3f)
            lineTo(9f, 7f)
            moveTo(15f, 3f)
            lineTo(15f, 7f)
            moveTo(6f, 7f)
            lineTo(18f, 7f)
            lineTo(18f, 11f)
            arcTo(6f, 6f, 0f, false, true, 6f, 11f)
            close()
            moveTo(12f, 17f)
            lineTo(12f, 21f)
        }
    val CheckCheck =
        SignalIcons.line("CheckCheck", 2f) {
            moveTo(1f, 12f)
            lineTo(6f, 17f)
            lineTo(17f, 6f)
            moveTo(11f, 16f)
            lineTo(13f, 18f)
            lineTo(23f, 7f)
        }
    val Check =
        SignalIcons.line("Check", 2.2f) {
            moveTo(5f, 12.5f)
            lineTo(10f, 17.5f)
            lineTo(19f, 7f)
        }
    val Close =
        line("Close") {
            moveTo(6f, 6f)
            lineTo(18f, 18f)
            moveTo(18f, 6f)
            lineTo(6f, 18f)
        }
    val Back =
        line("Back") {
            moveTo(15f, 5f)
            lineTo(8f, 12f)
            lineTo(15f, 19f)
        }
    val Alert =
        line("Alert") {
            moveTo(12f, 3.5f)
            lineTo(21.5f, 20f)
            lineTo(2.5f, 20f)
            close()
            moveTo(12f, 10f)
            lineTo(12f, 14f)
            moveTo(12f, 17f)
            lineTo(12f, 17.2f)
        }
    val Attach =
        line("Attach") {
            moveTo(20f, 11.5f)
            lineTo(12f, 19.5f)
            arcTo(4.6f, 4.6f, 0f, false, true, 5.5f, 13f)
            lineTo(13.5f, 5f)
            arcTo(3f, 3f, 0f, false, true, 17.8f, 9.2f)
            lineTo(10f, 17f)
            arcTo(1.5f, 1.5f, 0f, false, true, 7.9f, 14.9f)
            lineTo(15f, 7.8f)
        }
    val Camera =
        line("Camera") {
            moveTo(3.5f, 8f)
            lineTo(7.5f, 8f)
            lineTo(9f, 5.5f)
            lineTo(15f, 5.5f)
            lineTo(16.5f, 8f)
            lineTo(20.5f, 8f)
            lineTo(20.5f, 19f)
            lineTo(3.5f, 19f)
            close()
            moveTo(15.5f, 13f)
            arcTo(3.5f, 3.5f, 0f, true, true, 15.49f, 13f)
        }
    val Copy =
        line("Copy") {
            moveTo(9f, 9f)
            lineTo(20f, 9f)
            lineTo(20f, 20f)
            lineTo(9f, 20f)
            close()
            moveTo(5.5f, 15f)
            lineTo(4f, 15f)
            lineTo(4f, 4f)
            lineTo(15f, 4f)
            lineTo(15f, 5.5f)
        }
    // Skill workbench: file kinds and file actions.
    val Image =
        line("Image") {
            moveTo(4f, 5f)
            lineTo(20f, 5f)
            lineTo(20f, 19f)
            lineTo(4f, 19f)
            close()
            moveTo(4f, 16f)
            lineTo(9f, 11f)
            lineTo(13f, 15f)
            lineTo(15.5f, 12.5f)
            lineTo(20f, 17f)
            moveTo(15.5f, 8.2f)
            arcTo(1.3f, 1.3f, 0f, true, true, 15.49f, 8.2f)
        }
    val Binary =
        line("Binary") {
            moveTo(14f, 3f)
            lineTo(5f, 3f)
            lineTo(5f, 21f)
            lineTo(19f, 21f)
            lineTo(19f, 8f)
            lineTo(14f, 3f)
            lineTo(14f, 8f)
            lineTo(19f, 8f)
            moveTo(9f, 12f)
            lineTo(9f, 17f)
            moveTo(13f, 12f)
            lineTo(15f, 12f)
            lineTo(15f, 17f)
            lineTo(13f, 17f)
            close()
        }
    val Markdown =
        line("Markdown") {
            moveTo(3f, 6f)
            lineTo(21f, 6f)
            lineTo(21f, 18f)
            lineTo(3f, 18f)
            close()
            moveTo(6.5f, 15f)
            lineTo(6.5f, 9f)
            lineTo(9f, 12f)
            lineTo(11.5f, 9f)
            lineTo(11.5f, 15f)
            moveTo(16.5f, 9f)
            lineTo(16.5f, 15f)
            moveTo(14.5f, 13f)
            lineTo(16.5f, 15f)
            lineTo(18.5f, 13f)
        }
    val Branch =
        line("Branch") {
            moveTo(6f, 3.5f)
            lineTo(6f, 14f)
            moveTo(6f, 16f)
            arcTo(2f, 2f, 0f, true, true, 5.99f, 16f)
            moveTo(18f, 5f)
            arcTo(2f, 2f, 0f, true, true, 17.99f, 5f)
            moveTo(18f, 9f)
            quadTo(18f, 14f, 8f, 16.5f)
        }
    val Upload =
        line("Upload") {
            moveTo(12f, 15f)
            lineTo(12f, 3f)
            moveTo(7f, 8f)
            lineTo(12f, 3f)
            lineTo(17f, 8f)
            moveTo(4f, 16f)
            lineTo(4f, 21f)
            lineTo(20f, 21f)
            lineTo(20f, 16f)
        }
    val Trash =
        line("Delete") {
            moveTo(4f, 7f)
            lineTo(20f, 7f)
            moveTo(9.5f, 7f)
            lineTo(9.5f, 4f)
            lineTo(14.5f, 4f)
            lineTo(14.5f, 7f)
            moveTo(6f, 7f)
            lineTo(7f, 20f)
            lineTo(17f, 20f)
            lineTo(18f, 7f)
            moveTo(10f, 11f)
            lineTo(10f, 16f)
            moveTo(14f, 11f)
            lineTo(14f, 16f)
        }
    val FilePlus =
        line("New file") {
            moveTo(14f, 3f)
            lineTo(5f, 3f)
            lineTo(5f, 21f)
            lineTo(19f, 21f)
            lineTo(19f, 8f)
            lineTo(14f, 3f)
            lineTo(14f, 8f)
            lineTo(19f, 8f)
            moveTo(12f, 11.5f)
            lineTo(12f, 17.5f)
            moveTo(9f, 14.5f)
            lineTo(15f, 14.5f)
        }
    val FolderPlus =
        line("New folder") {
            moveTo(3f, 6f)
            lineTo(10f, 6f)
            lineTo(12f, 8.5f)
            lineTo(21f, 8.5f)
            lineTo(21f, 19f)
            lineTo(3f, 19f)
            close()
            moveTo(12f, 11f)
            lineTo(12f, 16.5f)
            moveTo(9.25f, 13.75f)
            lineTo(14.75f, 13.75f)
        }
    val Move =
        line("Move") {
            moveTo(4f, 12f)
            lineTo(20f, 12f)
            moveTo(15f, 7f)
            lineTo(20f, 12f)
            lineTo(15f, 17f)
        }
    val Undo =
        line("Undo") {
            moveTo(9f, 5f)
            lineTo(4f, 10f)
            lineTo(9f, 15f)
            moveTo(4f, 10f)
            lineTo(14f, 10f)
            quadTo(20f, 10f, 20f, 15f)
            quadTo(20f, 20f, 14f, 20f)
            lineTo(11f, 20f)
        }
    val More =
        SignalIcons.solid("More") {
            for (x in listOf(5f, 12f, 19f)) {
                moveTo(x + 1.7f, 12f)
                arcTo(1.7f, 1.7f, 0f, true, true, x - 1.7f, 12f)
                arcTo(1.7f, 1.7f, 0f, true, true, x + 1.7f, 12f)
            }
        }
    // Diagrams drawn from Markdown: their kinds and viewer actions.
    val Code =
        line("Code") {
            moveTo(16f, 18f)
            lineTo(22f, 12f)
            lineTo(16f, 6f)
            moveTo(8f, 6f)
            lineTo(2f, 12f)
            lineTo(8f, 18f)
        }
    val Expand =
        line("Expand") {
            moveTo(15f, 3f)
            lineTo(21f, 3f)
            lineTo(21f, 9f)
            moveTo(9f, 21f)
            lineTo(3f, 21f)
            lineTo(3f, 15f)
            moveTo(21f, 3f)
            lineTo(14f, 10f)
            moveTo(3f, 21f)
            lineTo(10f, 14f)
        }
    val ZoomIn =
        line("ZoomIn") {
            moveTo(19f, 11f)
            arcTo(8f, 8f, 0f, true, true, 18.99f, 10.9f)
            moveTo(21f, 21f)
            lineTo(16.65f, 16.65f)
            moveTo(11f, 8f)
            lineTo(11f, 14f)
            moveTo(8f, 11f)
            lineTo(14f, 11f)
        }
    val ZoomOut =
        line("ZoomOut") {
            moveTo(19f, 11f)
            arcTo(8f, 8f, 0f, true, true, 18.99f, 10.9f)
            moveTo(21f, 21f)
            lineTo(16.65f, 16.65f)
            moveTo(8f, 11f)
            lineTo(14f, 11f)
        }
    val Fit =
        line("Fit") {
            moveTo(3f, 7f)
            lineTo(3f, 5f)
            quadTo(3f, 3f, 5f, 3f)
            lineTo(7f, 3f)
            moveTo(17f, 3f)
            lineTo(19f, 3f)
            quadTo(21f, 3f, 21f, 5f)
            lineTo(21f, 7f)
            moveTo(21f, 17f)
            lineTo(21f, 19f)
            quadTo(21f, 21f, 19f, 21f)
            lineTo(17f, 21f)
            moveTo(7f, 21f)
            lineTo(5f, 21f)
            quadTo(3f, 21f, 3f, 19f)
            lineTo(3f, 17f)
        }
    val Sequence =
        line("Sequence") {
            moveTo(8f, 3f)
            lineTo(4f, 7f)
            lineTo(8f, 11f)
            moveTo(4f, 7f)
            lineTo(20f, 7f)
            moveTo(16f, 21f)
            lineTo(20f, 17f)
            lineTo(16f, 13f)
            moveTo(20f, 17f)
            lineTo(4f, 17f)
        }
    val Pie =
        line("Pie") {
            moveTo(21.2f, 15.9f)
            arcTo(10f, 10f, 0f, true, true, 8f, 2.8f)
            moveTo(13f, 3f)
            lineTo(13f, 11f)
            lineTo(21f, 11f)
            arcTo(8f, 8f, 0f, false, false, 13f, 3f)
            close()
        }
}

@Composable
internal fun ActionIcon(
    label: String,
    icon: ImageVector,
    enabled: Boolean = true,
    compact: Boolean = false,
    onClick: () -> Unit,
) {
    TooltipBox(
        positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
        tooltip = { PlainTooltip { Text(label) } },
        state = rememberTooltipState(),
    ) {
        IconButton(
            onClick = onClick,
            enabled = enabled,
            modifier = if (compact) Modifier.size(32.dp) else Modifier,
        ) {
            Icon(icon, label, Modifier.size(if (compact) 16.dp else 22.dp))
        }
    }
}

@Composable
internal fun SearchField(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    change: (String) -> Unit,
) {
    TextField(
        value,
        change,
        modifier.fillMaxWidth(),
        placeholder = { Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis) },
        keyboardOptions = InputKeyboards.Search,
        singleLine = true,
        shape = RoundedCornerShape(12.dp),
        textStyle = MaterialTheme.typography.bodyMedium,
        colors =
            TextFieldDefaults.colors(
                focusedIndicatorColor = Color.Transparent,
                unfocusedIndicatorColor = Color.Transparent,
                focusedContainerColor = MaterialTheme.colorScheme.surfaceVariant,
                unfocusedContainerColor = MaterialTheme.colorScheme.surfaceVariant,
            ),
    )
}

@Composable
internal fun DetailHeader(
    title: String,
    subtitle: String,
    back: () -> Unit,
    actions: @Composable RowScope.() -> Unit,
) {
    androidx.compose.material3.TopAppBar(
        title = {
            Column {
                Text(
                    title,
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (subtitle.isNotBlank())
                    Text(
                        subtitle,
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
            }
        },
        navigationIcon = {
            ActionIcon("Retour", CairnIcons.Back, onClick = back)
        },
        actions = actions,
        windowInsets = WindowInsets(0, 0, 0, 0),
        colors =
            TopAppBarDefaults.topAppBarColors(
                containerColor = MaterialTheme.colorScheme.background
            ),
    )
}
