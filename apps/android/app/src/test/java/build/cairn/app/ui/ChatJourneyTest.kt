package build.cairn.app.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import java.io.File
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ChatJourneyTest : ChatJourneyCases() {
    @Before
    fun initializeImageDecoder() {
        // Both artifact journeys decode previews on IO threads. Like ArtifactSwipeTest, run
        // Robolectric's native file decoder on the test thread first so JNI can resolve java.nio.
        val warm = File.createTempFile("warm", ".png")
        warm.outputStream().use {
            Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)
                .compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        BitmapFactory.decodeFile(warm.path)?.recycle()
        warm.delete()
    }

    @Test fun inlineImageOpensTheChatFile() = exercise(sharingOnly = false, inlineMedia = true)

    @Test fun chatMessagesQuestionsAndArtifacts() = exercise(false)

    @Test
    @Config(qualifiers = "w800dp-h915dp-mdpi")
    fun railRefocusesTheOpenComposer() = exercise(sharingOnly = false, reopenDraftFromRail = true)
}
