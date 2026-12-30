package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.datastore.preferences.core.edit
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.WorkManagerTestInitHelper
import build.cairn.app.data.*
import build.cairn.app.initializeSynchronousWorkManager
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.*
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.*
import org.junit.Assert.*
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class ScopeTransitionTest {
    @get:Rule val compose = createComposeRule()
    private val application = ApplicationProvider.getApplicationContext<Application>()
    private lateinit var jobs: CoroutineScope
    private val fixtureUi = FixtureUi(compose)
    private val origin = "https://scope-transition.invalid/"
    private val values = ConcurrentHashMap<String, String>()
    private val vault =
        object : SessionVault {
            override fun read(origin: String): String? = values[origin]

            override fun write(origin: String, cookie: String?) {
                if (cookie == null) values.remove(origin) else values[origin] = cookie
            }
        }
    private val first = Installation("first", "Première", InstallationRole.Owner)
    private val second = Installation("second", "Deuxième", InstallationRole.Member)
    private val session =
        AtomicReference(
            Session(true, "csrf", CairnAccount("account", "a@example.test"), listOf(first, second))
        )
    @Volatile private var accountSessionStatus = 200
    @Volatile private var installationListStatus = 200
    private lateinit var vm: CairnViewModel
    private lateinit var cachedFile: File
    private var mounted by mutableStateOf(false)

    @Before
    fun setup() {
        initializeSynchronousWorkManager(application)
        // The fixture exercises scope changes and persistence with real CairnApi instances.
        val client = OkHttpClient.Builder().addInterceptor(::respond).build()
        vm =
            CairnViewModel(application, vault, beaconOrigin = "") { url, installation ->
                CairnApi(url, vault, client, installation)
            }
        fixtureUi.setContent(vm) {
            jobs = rememberCoroutineScope()
            CairnTheme {
                if (mounted) CairnApp(vm = vm) else Box(Modifier.fillMaxSize())
            }
        }
        compose.waitUntil(20000) { vm.state.value.ready }
        action {
            application.dataStore.edit { it.clear() }
            values[origin] = "cairn_session=fixture; path=/"
            vm.connect(origin)
            assertEquals(
                "Fixture connection must select an installation",
                first,
                vm.state.value.installation,
            )
        }
    }

    @Volatile private var duringLogout: () -> Unit = {}

    private fun respond(chain: Interceptor.Chain): Response {
        val request = chain.request()
        val path = request.url.encodedPath
        val status =
            when (path) {
                "/api/account/session" -> accountSessionStatus
                "/api/installations" -> installationListStatus
                "/api/account/logout" -> 503.also { duringLogout() }
                else -> 200
            }
        val body =
            when (path) {
                "/api/account/session" -> wireJson.encodeToString(session.get())
                "/api/installations" -> wireJson.encodeToString(session.get().installations)
                "/api/account/logout",
                "/api/account/options",
                "/api/account/methods" -> "{}"
                else ->
                    when (path.substringAfterLast('/')) {
                        "overview" -> installationOverviewFixture()
                        "models" -> "{}"
                        "projects" -> """{"projects":[]}"""
                        "agents" -> """{"agents":[]}"""
                        "mcps" -> """{"mcps":[]}"""
                        else -> "[]"
                    }
            }
        return Response.Builder()
            .request(request)
            .protocol(Protocol.HTTP_1_1)
            .code(status)
            .message("Scope transition fixture")
            .body(body.toResponseBody())
            .build()
    }

    @After
    fun cleanup() {
        try {
            fixtureUi.close()
        } finally {
            WorkManagerTestInitHelper.closeWorkDatabase()
        }
    }

    private fun start(block: suspend () -> Unit): Pair<Job, AtomicReference<Throwable?>> {
        val failure = AtomicReference<Throwable?>(null)
        lateinit var job: Job
        compose.runOnIdle {
            job = jobs.launch {
                try {
                    block()
                } catch (error: Throwable) {
                    failure.set(error)
                }
            }
        }
        return job to failure
    }

    private fun finish(pending: Pair<Job, AtomicReference<Throwable?>>) {
        compose.waitUntil(30000) {
            // Compose's clock does not deliver platform callbacks on Android's main Looper.
            ShadowLooper.idleMainLooper()
            pending.first.isCompleted
        }
        pending.second.get()?.let { throw AssertionError("Fixture action failed", it) }
        compose.waitForIdle()
    }

    private fun action(block: suspend () -> Unit) = finish(start(block))

    private fun seed(): Long {
        action {
            vm.historyCache.save(
                "retained",
                timelineCache(
                    1,
                    "v2:r:1",
                    LiveState(),
                    listOf(
                        ChatEvent(
                            id = 1,
                            createdAt = 1,
                            type = "chat.user",
                            text = "fixture",
                        )
                    ),
                ),
                true,
            )
            vm.notifications.setSeen(setOf("question"))
            vm.notifications.setAlertsUntil(42)
        }
        compose.runOnIdle {
            vm.localReads["chat:read"] = 42
            vm.chatDrafts["draft"] = ChatDraft(text = "private draft")
            cachedFile =
                File(application.cacheDir, "cairn-files/retained").apply {
                    parentFile!!.mkdirs()
                    writeText("fixture")
                }
        }
        return vm.historyCache.generation
    }

    private fun assertTransientCleared() {
        compose.runOnIdle {
            assertTrue(vm.localReads.isEmpty())
            assertTrue(vm.chatDrafts.isEmpty())
        }
    }

    private fun assertStorageCleared(generation: Long) {
        assertTrue(vm.historyCache.generation > generation)
        assertFalse(cachedFile.exists())
        action { assertNull(vm.historyCache.read("retained")) }
        assertTransientCleared()
    }

    @Test
    fun sameScopeAndCsrfRetainStorageAndNotificationHistory() {
        val generation = seed()
        action { vm.retrySession() }
        assertEquals(generation, vm.historyCache.generation)
        assertTrue(cachedFile.exists())
        action {
            assertNotNull(vm.historyCache.read("retained"))
            assertEquals(setOf("question"), vm.notifications.seen())
            assertEquals(42L, vm.notifications.alertsUntil())
        }
        assertTransientCleared()
    }

    @Test
    fun aPageLeftFromAnotherInstallationWritesNoDraft() {
        val before = vm.draftScope
        action { vm.retrySession() }
        assertTrue(vm.canSaveChatDraft("new:1", before))

        session.set(session.get().copy(installations = listOf(second)))
        action { vm.retrySession() }
        assertFalse(vm.canSaveChatDraft("new:1", before))
        assertTrue(vm.canSaveChatDraft("new:1", vm.draftScope))
    }

    @Test
    fun csrfAccountInstallationAndRoleEachInvalidateStorage() {
        val changes =
            listOf<(Session) -> Session>(
                { it.copy(csrf = "new-csrf") },
                { it.copy(account = CairnAccount("other", "b@example.test")) },
                { it.copy(installations = listOf(second)) },
                { it.copy(installations = listOf(second.copy(role = InstallationRole.Owner))) },
            )
        for (change in changes) {
            val generation = seed()
            session.set(change(session.get()))
            action { vm.retrySession() }
            assertStorageCleared(generation)
        }
    }

    @Test
    fun revokedLastAccessClearsStorageAndLeavesAccountSignedIn() {
        val generation = seed()
        session.set(session.get().copy(installations = emptyList()))
        compose.runOnIdle { vm.report(ApiException(403, "access revoked")) }
        compose.waitUntil(20000) {
            ShadowLooper.idleMainLooper()
            vm.state.value.installation == null
        }
        assertStorageCleared(generation)
        assertTrue(vm.state.value.session.authenticated)
        assertNull(vm.state.value.installation)
        action {
            assertTrue(vm.notifications.seen().isEmpty())
            assertNull(vm.notifications.alertsUntil())
        }
    }

    @Test
    fun revokedLastAccessExplainsTheChangeOnTheAccountPage() {
        session.set(session.get().copy(installations = emptyList()))
        compose.runOnIdle { vm.report(ApiException(403, "access revoked")) }
        compose.waitUntil(20000) {
            ShadowLooper.idleMainLooper()
            vm.state.value.notice != null && !vm.state.value.busy
        }
        assertNull(vm.state.value.installation)

        // The next poll can finish before the account page shows the notice.
        action { vm.refreshInstallations() }
        compose.runOnIdle { mounted = true }
        val notice = compose.onNodeWithText("Votre accès à cette installation a changé.")
        compose.waitUntil(20000) {
            ShadowLooper.idleMainLooper()
            runCatching { notice.assertIsDisplayed() }.isSuccess
        }
        compose.onNodeWithText("Où vont travailler vos agents ?").assertIsDisplayed()
    }

    @Test
    fun anEmptyInstallationListClearsThePreviousRefreshError() {
        session.set(session.get().copy(installations = emptyList()))
        action { vm.refreshInstallations() }
        assertNull(vm.state.value.installation)

        installationListStatus = 503
        action {
            try {
                vm.refreshInstallations()
                fail("Fixture refuses the installation list")
            } catch (error: ApiException) {
                assertEquals(503, error.status)
                vm.report(error)
            }
        }
        assertNotNull(vm.state.value.error)

        installationListStatus = 200
        action { vm.refreshInstallations() }
        assertNull(vm.state.value.error)
    }

    @Test
    fun anAccountWithoutAccessOpensItsFirstNewInstallation() {
        session.set(session.get().copy(installations = emptyList()))
        action { vm.refreshInstallations() }
        assertNull(vm.state.value.installation)

        session.set(session.get().copy(installations = listOf(second)))
        action { vm.refreshInstallations() }
        assertEquals(second, vm.state.value.installation)
    }

    @Test
    fun absentSessionClearsLocalStateWithApplicationMounted() {
        compose.runOnIdle { mounted = true }
        val generation = seed()
        session.set(Session())
        action { vm.retrySession() }
        assertStorageCleared(generation)
        assertFalse(vm.state.value.session.authenticated)
        assertTrue(values.isEmpty())
    }

    @Test
    fun expiredSessionImmediatelyLeavesWorkspaceAndEventuallyForgetsCredentials() {
        val generation = seed()
        compose.runOnIdle {
            vm.report(ApiException(401, "expired"))
            assertFalse(vm.state.value.session.authenticated)
            assertEquals("Session expirée. Reconnectez-vous.", vm.state.value.error)
            assertTrue(values.isEmpty())
        }
        compose.waitUntil(20000) {
            ShadowLooper.idleMainLooper()
            vm.historyCache.generation > generation && !cachedFile.exists() && values.isEmpty()
        }
        assertStorageCleared(generation)
    }

    @Test
    fun nothingShownWhileSigningOutOutlivesTheSession() {
        seed()
        val manager = application.getSystemService(android.app.NotificationManager::class.java)
        val notified = AtomicBoolean()
        duringLogout = {
            // What a followed conversation could still say while the server answers.
            manager.createNotificationChannel(android.app.NotificationChannel("late", "Late", 3))
            manager.notify(
                1,
                android.app.Notification.Builder(application, "late")
                    .setSmallIcon(build.cairn.app.R.drawable.ic_cairn_monochrome)
                    .build(),
            )
            assertEquals(1, manager.activeNotifications.size)
            notified.set(true)
        }
        expectRefusedLogout()
        assertTrue("A notification was shown during logout", notified.get())
        assertEquals(0, manager.activeNotifications.size)
    }

    private fun expectRefusedLogout() {
        action {
            try {
                vm.logout()
                fail("Fixture refuses logout")
            } catch (error: ApiException) {
                assertEquals(503, error.status)
            }
        }
    }

    @Test
    fun comparisonRetriesAreScopedAndForgottenEvenWhenRemoteLogoutFails() {
        val workspace = vm.state.value
        val otherInstallation = workspace.copy(installation = second)
        val otherAccount =
            workspace.copy(
                session = workspace.session.copy(account = CairnAccount("other", "b@example.test"))
            )
        val candidate = "51000000-0000-4000-8000-000000000003"
        val receipts = vm.comparisonReceipts
        lateinit var original: String
        lateinit var other: String
        action {
            original = receipts.retry(workspace, candidate)
            other = receipts.retry(otherInstallation, candidate)
            assertNotEquals(original, other)
            assertNotEquals(original, receipts.retry(otherAccount, candidate))
            assertEquals(original, receipts.retry(workspace, candidate))
        }

        expectRefusedLogout()
        action {
            assertNotEquals(original, receipts.retry(workspace, candidate))
            assertNotEquals(other, receipts.retry(otherInstallation, candidate))
            receipts.clear()
        }
    }

    @Test
    fun refusedLogoutStillForgetsSessionAndClearsPrivateState() {
        val generation = seed()
        expectRefusedLogout()
        assertStorageCleared(generation)
        assertFalse(vm.state.value.session.authenticated)
        assertTrue(values.isEmpty())
    }

    @Test
    fun beaconFailurePreservesRestorableSessionAndCachedFiles() {
        val generation = seed()
        values[origin] = "cairn_session=fixture; path=/"
        val before = values.toMap()
        accountSessionStatus = 503
        action { vm.retrySession() }
        assertTrue(vm.state.value.restoringSession)
        assertEquals(before, values)
        assertEquals(generation, vm.historyCache.generation)
        assertTrue(cachedFile.exists())
    }

    @Test
    fun mountedWorkspaceKeepsItsApiWhileSwitchAndLastAccessCleanupSuspend() {
        compose.runOnIdle { mounted = true }
        compose.onNodeWithText("Installation hors ligne").assertIsDisplayed()
        suspendCleanup { vm.selectInstallation(second.id) }
        assertEquals(second.id, vm.state.value.installation?.id)
        suspendCleanup {
            session.set(session.get().copy(installations = emptyList()))
            vm.refreshInstallations()
        }
        assertNull(vm.state.value.installation)
        assertTrue(vm.state.value.session.authenticated)
        compose.onNodeWithText("Où vont travailler vos agents ?").assertIsDisplayed()
    }

    private fun suspendCleanup(block: suspend () -> Unit) {
        val entered = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val lock = start {
            application.dataStore.updateData {
                entered.complete(Unit)
                release.await()
                it
            }
        }
        val pending =
            try {
                compose.waitUntil(20000) { entered.isCompleted }
                val marker = "scope-transition"
                val oldApi = compose.runOnIdle {
                    vm.localReads[marker] = 1
                    vm.api
                }
                val transition = start(block)
                // Scope cleanup clears read markers before writing the new notification scope.
                compose.waitUntil(20000) {
                    ShadowLooper.idleMainLooper()
                    !vm.localReads.containsKey(marker)
                }
                compose.runOnIdle {
                    assertFalse(transition.first.isCompleted)
                    assertEquals(oldApi.installationId, vm.state.value.installation?.id)
                    assertSame(oldApi, vm.api)
                }
                transition
            } finally {
                release.complete(Unit)
            }
        finish(lock)
        finish(pending)
    }
}
