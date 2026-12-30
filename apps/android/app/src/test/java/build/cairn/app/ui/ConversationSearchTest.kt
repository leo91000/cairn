package build.cairn.app.ui

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.*
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.*
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ConversationSearchTest : ConversationSearchCases() {
    // Robolectric loops on dialog text fields above 320 dp (robolectric/robolectric#8460).
    // The device test runs this same editor at the native width.
    @Test
    @Config(qualifiers = "w320dp-h915dp-mdpi")
    override fun savingAGroupLocksTheEditorAndAFailureKeepsTheDraftForRetry() =
        super.savingAGroupLocksTheEditorAndAFailureKeepsTheDraftForRetry()

    @Test
    @Config(qualifiers = "w320dp-h915dp-mdpi")
    override fun creatingAndRenamingGroupsCountWholeUnicodeCodePoints() =
        super.creatingAndRenamingGroupsCountWholeUnicodeCodePoints()

    @Before
    fun setup() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @After
    fun cleanup() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }
}
