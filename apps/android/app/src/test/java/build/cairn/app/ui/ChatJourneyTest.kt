package build.cairn.app.ui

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
    @Before fun initializeImageDecoder() = warmUpNativePngDecoder()

    @Test fun inlineImageOpensTheChatFile() = exercise(sharingOnly = false, inlineMedia = true)

    @Test fun chatMessagesQuestionsAndArtifacts() = exercise(false)

    @Test
    @Config(qualifiers = "w800dp-h915dp-mdpi")
    fun railRefocusesTheOpenComposer() = exercise(sharingOnly = false, reopenDraftFromRail = true)
}
