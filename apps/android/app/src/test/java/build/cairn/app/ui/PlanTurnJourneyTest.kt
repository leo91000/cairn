package build.cairn.app.ui

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PlanTurnJourneyTest : PlanTurnCases() {
    @org.junit.Before
    fun initializeWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @org.junit.After
    fun closeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }
}
