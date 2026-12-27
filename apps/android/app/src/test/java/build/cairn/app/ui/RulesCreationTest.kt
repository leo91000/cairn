package build.cairn.app.ui

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.WorkManagerTestInitHelper
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.After
import org.junit.Before
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class RulesCreationTest : RulesCreationCases() {
    @Before
    fun initializeWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @After
    fun closeWork() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }
}
