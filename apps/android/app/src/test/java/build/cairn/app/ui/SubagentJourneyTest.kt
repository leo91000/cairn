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
class SubagentJourneyTest : SubagentCases() {
    @Test
    @Config(qualifiers = "w800dp-h1024dp-mdpi")
    fun tabletOpensTheSecondDelegatedConversationFromThePanel() =
        opensTheSecondDelegatedConversationFromThePanel()

    @Before
    fun setup() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @After
    fun cleanup() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }
}
