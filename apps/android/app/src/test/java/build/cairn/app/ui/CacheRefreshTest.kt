package build.cairn.app.ui

import androidx.test.core.app.ApplicationProvider
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.After
import org.junit.Before
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class CacheRefreshTest : CacheRefreshCases() {
    @Before
    fun setup() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext())
    }

    @After
    fun cleanup() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }
}
