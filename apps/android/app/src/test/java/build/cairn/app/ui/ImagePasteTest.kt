package build.cairn.app.ui

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.*
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.*
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ImagePasteTest : ImagePasteCases() {
    @get:Rule internal val fileProvider = FileProviderRule()

    // Robolectric #8460 loops on dialog text fields above 320 dp. Device uses native width.
    @Test
    @Config(qualifiers = "w320dp-h915dp-mdpi")
    override fun reviewedVisualsSendFlattenedPixelsOnly() =
        super.reviewedVisualsSendFlattenedPixelsOnly()

    @Before
    fun setup() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @After
    fun cleanup() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }
}
