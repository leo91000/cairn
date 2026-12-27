package build.cairn.app.ui

import android.graphics.Bitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.captureToImage
import java.io.File

internal fun SemanticsNodeInteraction.capturePng(file: File) {
    captureToImage().asAndroidBitmap().writePng(file)
}

internal fun Bitmap.writePng(file: File) {
    file.outputStream().use {
        check(compress(Bitmap.CompressFormat.PNG, 100, it)) { "Failed to encode $file" }
    }
}
