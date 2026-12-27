package build.cairn.app.ui

import androidx.test.core.app.ApplicationProvider
import build.cairn.app.initializeSynchronousWorkManager
import org.junit.*
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class CairnAccountJourneyTest : CairnAccountCases() {
    @Before
    fun initializeWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext())
    }

    @After
    fun closeWork() {
        androidx.work.testing.WorkManagerTestInitHelper.closeWorkDatabase()
    }

    @Test fun installationSubdomain() = ownerChangesTheWebAddressThroughBeacon()

    @Test
    fun emailCodeOpensInstallationAndLogsOut() =
        emailCodeOpensTheOnlyInstallationAndLogoutRevokesTheAccount()

    @Test
    fun installationSelectionAndMemberRole() =
        switchingToASharedInstallationHidesManagementAndRestoresTheSelection()

    @Test
    fun revokedLastAccessExplainsTheAccountPage() =
        revokedLastInstallationShowsTheAccountPageAndExplainsTheChange()

    @Test
    fun storedSessionSurvivesNetworkFailure() =
        unavailableBeaconServiceRetriesTheStoredSessionAndOnlyRejectionSignsOut()
}
