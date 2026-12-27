package build.cairn.app.ui

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File

internal fun saveDeviceScreenshot(relativePath: String) {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    val file = File(instrumentation.targetContext.filesDir, relativePath)
    file.parentFile?.mkdirs()

    val bitmap = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
    try {
        bitmap.writePng(file)
    } finally {
        bitmap.recycle()
    }
}
