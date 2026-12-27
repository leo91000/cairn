package build.cairn.app.data

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [32])
class NativePushTest : NativePushCases() {
    @Before
    fun configureWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Context>())
    }

    @Test
    fun allInstallationsAndRevocation() =
        bothInstallationsNotifyButRemovedMembersAndLoggedOutDevicesDoNot()

    @Test fun chatNotifications() = chatNotificationsSayWhatHappenedAndOfferAnAnswer()

    @Test fun ruleBudgetAlerts() = ruleBudgetAlertsReachTheirCreatorWithoutAConversation()
}
