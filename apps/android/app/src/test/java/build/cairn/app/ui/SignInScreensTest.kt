package build.cairn.app.ui

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.height
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewModelScope
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.WorkManagerTestInitHelper
import build.cairn.app.data.*
import build.cairn.app.initializeSynchronousWorkManager
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.launch
import okhttp3.mockwebserver.*
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], qualifiers = "w412dp-h915dp-xhdpi")
class SignInScreensTest {
    @get:Rule val compose = createComposeRule()

    @Before
    fun initializeWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @After
    fun closeWork() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }

    private class Beacon : Dispatcher() {
        val requests = CopyOnWriteArrayList<Pair<String, String>>()
        val gitHubLinks = CopyOnWriteArrayList<String>()
        @Volatile var signedIn = false
        @Volatile var passkeys = false
        @Volatile var proven = true
        @Volatile var reachable = true
        @Volatile var throttled = false
        @Volatile var finished = false
        val answer = CountDownLatch(1)
        @Volatile var installations = "[]"
        @Volatile var methods = """{"id":"email","kind":"email","label":"alice@example.test"}"""

        fun sent(path: String) = requests.filter { it.first == path }.map { it.second }

        private val session
            get() =
                """{"authenticated":true,"csrf":"csrf","account":{"id":"account","email":"alice@example.test"},"installations":$installations}"""

        override fun dispatch(request: RecordedRequest): MockResponse {
            val path = request.path.orEmpty().removePrefix("/api")
            val body = request.body.readUtf8()
            requests += path to body
            fun json(value: String) = MockResponse().setBody(value)
            fun refused(status: Int, message: String) =
                MockResponse().setResponseCode(status).setBody("""{"error":"$message"}""")
            return when (path) {
                "/account/session" -> json(if (signedIn) session else """{"authenticated":false}""")
                "/account/options" -> json("""{"google":true,"github":true,"passkeys":$passkeys}""")
                "/account/methods" -> json("""{"methods":[$methods]}""")
                "/account/methods/remove" ->
                    if (proven) {
                        methods = methods.substringBefore(",{")
                        json("{}")
                    } else refused(403, "Confirm your identity before continuing")
                "/account/email-code" ->
                    if (throttled) refused(429, "Trop de demandes")
                    else json("""{"challenge":"challenge"}""")
                "/account/reauth/email" -> {
                    proven = true
                    json("{}")
                }
                "/account/verify" ->
                    if ("12345678" in body) {
                        signedIn = true
                        json(session).addHeader("Set-Cookie", "cairn_session=a; Path=/; HttpOnly")
                    } else refused(401, "Code refusé")
                "/account/oauth/github/start" -> {
                    val link =
                        request.requestUrl!!
                            .resolve(
                                "/api/account/oauth/github/native/browser?token=launch-${sent(path).size}"
                            )!!
                            .toString()
                    gitHubLinks += link
                    json("""{"challenge":"c","secret":"s","url":"$link"}""")
                }
                "/account/oauth/github/native/finish" ->
                    if (finished) {
                        answer.await(10, TimeUnit.SECONDS)
                        signedIn = true
                        json(session).addHeader("Set-Cookie", "cairn_session=a; Path=/; HttpOnly")
                    } else json("""{"pending":true}""")
                "/account/passkeys/login/start" ->
                    json("""{"challenge":"c","options":{"publicKey":{}}}""")
                "/account/passkeys/login/finish" -> {
                    signedIn = true
                    json(session).addHeader("Set-Cookie", "cairn_session=a; Path=/; HttpOnly")
                }
                "/account/passkeys/register/finish" -> json("{}")
                "/account/passkeys/register/start" ->
                    if (!reachable)
                        MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST)
                    else if (proven) json("""{"challenge":"c","options":{"publicKey":{}}}""")
                    else refused(403, "Confirm your identity before continuing")
                "/installations" -> json(installations)
                else -> MockResponse().setResponseCode(404).setBody("{}")
            }
        }
    }

    private class Credentials : CairnCredentials {
        val opened = CopyOnWriteArrayList<String>()

        override suspend fun google(clientId: String, nonce: String) = error("unused")

        override suspend fun authenticatePasskey(options: String) = """{"id":"key"}"""

        override suspend fun createPasskey(options: String) = """{"id":"key"}"""

        override fun openGitHub(url: String) {
            opened += url
        }
    }

    private val application = ApplicationProvider.getApplicationContext<Application>()
    private val credentials = Credentials()
    private val vault = MemoryVault()

    private fun journey(
        beacon: Beacon = Beacon(),
        last: LastSignIn? = null,
        block: (Beacon, CairnViewModel) -> Unit,
    ) =
        MockWebServer().use { server ->
            server.dispatcher = beacon
            server.start()
            val origin = server.url("/").toString()
            if (beacon.signedIn) vault.write(origin, "cairn_session=a; Path=/; HttpOnly")
            if (last != null)
                kotlinx.coroutines.runBlocking {
                    Preferences(application).setLastSignIn(origin, last)
                }
            val vm = CairnViewModel(application, vault, origin)
            val models = ViewModelStore().apply { put("sign-in", vm) }
            var mounted by mutableStateOf(true)
            try {
                compose.setContent {
                    if (mounted) CairnTheme { CairnApp(vm = vm, credentials = credentials) }
                }
                block(beacon, vm)
            } finally {
                compose.runOnIdle { mounted = false }
                compose.waitForIdle()
                models.clear()
            }
        }

    /** ViewModel preference edits resume on the main looper, which waitUntil alone never drains. */
    private fun until(condition: () -> Boolean) =
        compose.waitUntil(10_000) {
            compose.waitForIdle()
            condition()
        }

    private fun shown(matcher: SemanticsMatcher) = until {
        compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
    }

    private fun askForACode() {
        shown(hasContentDescription("Adresse e-mail"))
        compose.onNodeWithContentDescription("Adresse e-mail").performTextInput("alice")
        compose.onNodeWithText("@gmail.com").performClick()
        compose.onNodeWithContentDescription("Recevoir un code").performClick()
        shown(hasContentDescription("Code reçu par e-mail"))
    }

    private val codeField
        get() = compose.onNodeWithContentDescription("Code reçu par e-mail")

    @Test
    fun aCompleteCodeIsSentOnceAndItsCorrectionWaitsForATap() = journey { beacon, _ ->
        askForACode()
        assertTrue(beacon.sent("/account/email-code").single().contains("alice@gmail.com"))
        codeField.performTextInput("11112222")
        shown(hasText("Code refusé"))
        assertEquals(1, beacon.sent("/account/verify").size)

        codeField.performTextReplacement("1111222")
        compose.onNodeWithText("Code refusé").assertDoesNotExist()
        codeField.performTextReplacement("12345678")
        compose.waitForIdle()
        assertEquals(1, beacon.sent("/account/verify").size)
        compose.onNodeWithText("Se connecter").performClick()
        shown(hasText("Où vont travailler vos agents ?"))
        assertEquals(2, beacon.sent("/account/verify").size)
    }

    @Test
    fun aCopiedCodeSignsInAndAnythingElseIsExplained() = journey { beacon, _ ->
        askForACode()
        val clipboard = application.getSystemService(ClipboardManager::class.java)
        clipboard.setPrimaryClip(ClipData.newPlainText("", "Facture 123456789"))
        compose.onNodeWithText("Coller le code").performClick()
        shown(hasText("Le presse-papiers ne contient pas de code à 8 chiffres."))
        assertTrue(beacon.sent("/account/verify").isEmpty())
        clipboard.setPrimaryClip(ClipData.newPlainText("", "Votre code : 1234 5678."))
        compose.onNodeWithText("Coller le code").performClick()
        shown(hasText("Où vont travailler vos agents ?"))
        assertTrue(beacon.sent("/account/verify").single().contains("12345678"))
    }

    @Test
    fun codesAreFoundOnTheirOwnOnly() {
        assertEquals("12345678", codeIn("12345678"))
        assertEquals("12345678", codeIn("Code : 1234-5678"))
        assertNull(codeIn("123456789"))
        assertNull(codeIn("1234 567"))
    }

    @Test
    fun theAddressCanBeCorrected() = journey { _, vm ->
        askForACode()
        compose.onNodeWithContentDescription("Changer d’adresse e-mail").performClick()
        shown(hasContentDescription("Adresse e-mail"))
        compose.onNodeWithContentDescription("Adresse e-mail").assertTextContains("alice@gmail.com")
        assertNull(vm.state.value.emailForCode)
    }

    @Test
    fun theLastAccountComesBackWithItsMethodUntilItIsForgotten() =
        journey(last = LastSignIn("alice@example.test", AccountProvider.GitHub)) { beacon, vm ->
            shown(hasText("Continuer avec GitHub"))
            compose.onNodeWithText("Dernière connexion avec GitHub").assertExists()
            compose.onNodeWithText("Recevoir un code").performScrollTo().performClick()
            shown(hasContentDescription("Code reçu par e-mail"))
            assertTrue(beacon.sent("/account/email-code").single().contains("alice@example.test"))
            compose.onNodeWithContentDescription("Retour").performClick()
            // Going back corrects the address instead of offering the same one again.
            shown(hasContentDescription("Adresse e-mail"))
            compose.runOnIdle { vm.perform { forgetLastSignIn() } }
            until { !vm.state.value.busy }
            assertNull(kotlinx.coroutines.runBlocking { vm.lastSignIn() })
        }

    @Test
    fun gitHubOpensAgainWithAFreshLinkAndCanBeLeft() = journey { beacon, vm ->
        shown(hasContentDescription("Continuer avec GitHub"))
        // A tap at its position would work even on a button TalkBack cannot press.
        compose
            .onNodeWithContentDescription("Continuer avec GitHub")
            .assertHasClickAction()
            .performClick()
        shown(hasText("Terminez sur GitHub"))
        until { credentials.opened.size == 1 }
        compose.onNodeWithText("Rouvrir GitHub").performClick()
        until { credentials.opened.size == 2 }
        assertEquals(2, beacon.sent("/account/oauth/github/start").size)
        assertNotEquals(beacon.gitHubLinks.first(), beacon.gitHubLinks.last())
        assertEquals(beacon.gitHubLinks, credentials.opened)
        shown(hasText("Terminez sur GitHub"))
        compose.onNodeWithText("Choisir une autre méthode").performClick()
        shown(hasContentDescription("Adresse e-mail"))
        assertFalse(vm.state.value.session.authenticated)
    }

    @Test
    fun aPasskeyIsOfferedOnceAfterACode() =
        journey(Beacon().apply { passkeys = true }) { beacon, vm ->
            shown(hasContentDescription("Continuer avec une passkey"))
            askForACode()
            codeField.performTextInput("12345678")
            shown(hasText("La prochaine fois, sans code"))
            compose.onNodeWithText("Plus tard").performClick()
            shown(hasText("Où vont travailler vos agents ?"))
            assertNull(vm.passkeyOffer.value)
            beacon.signedIn = false
            until { !vm.state.value.busy }
            compose.runOnIdle { vm.perform { logout() } }
            shown(hasText("Content de vous revoir"))
            compose.onNodeWithText("Recevoir un code").performScrollTo().performClick()
            shown(hasContentDescription("Code reçu par e-mail"))
            codeField.performTextInput("12345678")
            shown(hasText("Où vont travailler vos agents ?"))
            assertNull(vm.passkeyOffer.value)
        }

    @Test
    fun aPasskeyJustCreatedSignsInTheNextTime() =
        journey(Beacon().apply { passkeys = true }) { beacon, vm ->
            shown(hasContentDescription("Continuer avec une passkey"))
            askForACode()
            codeField.performTextInput("12345678")
            shown(hasText("Créer ma passkey") and isEnabled())
            compose.onNodeWithText("Créer ma passkey").performClick()
            shown(hasText("Où vont travailler vos agents ?"))
            assertEquals(1, beacon.sent("/account/passkeys/register/finish").size)

            beacon.signedIn = false
            until { !vm.state.value.busy }
            compose.runOnIdle { vm.perform { logout() } }
            shown(hasText("Utiliser une passkey") and isEnabled())
            compose.onNodeWithText("Utiliser une passkey").performScrollTo().performClick()
            shown(hasText("Où vont travailler vos agents ?"))
            assertEquals(1, beacon.sent("/account/passkeys/login/finish").size)
        }

    @Test
    fun aPasskeyThatCannotBeCreatedSaysWhy() =
        journey(
            Beacon().apply {
                passkeys = true
                reachable = false
                installations = """[{"id":"home","name":"Maison","role":"owner","online":true}]"""
            }
        ) { beacon, vm ->
            shown(hasContentDescription("Continuer avec une passkey"))
            askForACode()
            codeField.performTextInput("12345678")
            shown(hasText("Créer ma passkey") and isEnabled())
            // The installation is open behind the offer, which keeps failures quiet elsewhere.
            until { vm.state.value.installation != null && !vm.state.value.busy }
            compose.onNodeWithText("Créer ma passkey").performClick()
            shown(hasText("Connexion impossible. Réessayez."))
            compose.onNodeWithText("La prochaine fois, sans code").assertExists()

            // Later on, the code no longer vouches for the account.
            beacon.reachable = true
            beacon.proven = false
            until { !vm.state.value.busy }
            compose.onNodeWithText("Créer ma passkey").performClick()
            until { vm.passkeyOffer.value == null }
            compose.onNodeWithText("La prochaine fois, sans code").assertDoesNotExist()
            assertEquals(
                "Le délai est passé. Créez votre passkey depuis Compte et connexion.",
                vm.state.value.notice,
            )
        }

    @Test
    @Config(qualifiers = "w360dp-h640dp-xhdpi", fontScale = 1.5f)
    fun aRefusedCodeRequestIsReadableOnASmallScreen() =
        journey(Beacon().apply { throttled = true }) { _, _ ->
            shown(hasContentDescription("Adresse e-mail"))
            compose
                .onNodeWithContentDescription("Adresse e-mail")
                .performTextInput("alice@example.test")
            compose.onNodeWithContentDescription("Recevoir un code").performClick()
            shown(hasText("Trop de demandes"))
            compose.onNodeWithText("Trop de demandes").assertIsDisplayed()
        }

    @Test
    @Config(qualifiers = "w360dp-h400dp-xhdpi", fontScale = 1.5f)
    fun aRefusedCodeSaysWhyInTheRoomAKeyboardLeaves() = journey { _, _ ->
        askForACode()
        codeField.performTextInput("11112222")
        shown(hasText("Code refusé"))
        compose.waitForIdle()
        val reason = compose.onNodeWithText("Code refusé").assertIsDisplayed()
        assertEquals(reason.getUnclippedBoundsInRoot().height, reason.getBoundsInRoot().height)

        // The corrected code waits for a tap, on a button that is in sight.
        codeField.performTextReplacement("12345678")
        val send = compose.onNodeWithText("Se connecter").assertIsDisplayed()
        assertEquals(send.getUnclippedBoundsInRoot().height, send.getBoundsInRoot().height)
    }

    @Test
    fun aSignInAcceptedWhileLeavingGitHubStillOpensTheAccount() = journey { beacon, vm ->
        shown(hasContentDescription("Continuer avec GitHub"))
        beacon.finished = true
        compose.onNodeWithContentDescription("Continuer avec GitHub").performClick()
        shown(hasText("Rouvrir GitHub"))
        until { credentials.opened.size == 1 }
        // The answer reaches the phone, but the main thread handles the tap first.
        compose.runOnUiThread {
            beacon.answer.countDown()
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            while (vault.read(vm.state.value.origin) == null) {
                check(System.nanoTime() < deadline) { "The session never reached the phone" }
                Thread.sleep(10)
            }
            vm.restartSignIn(AccountProvider.GitHub, credentials)
        }
        shown(hasText("Où vont travailler vos agents ?"))
        assertEquals(1, beacon.sent("/account/oauth/github/start").size)
    }

    @Test
    fun nothingElseStartsWhileAMethodIsBeingAdded() =
        journey(Beacon().apply { signedIn = true }) { _, vm ->
            shown(hasContentDescription("Compte et connexion : alice@example.test"))
            compose
                .onNodeWithContentDescription("Compte et connexion : alice@example.test")
                .performClick()
            shown(hasText("Associer GitHub"))
            compose.onNodeWithText("Créer une passkey").performScrollTo().assertIsEnabled()
            until { !vm.state.value.busy }
            compose.onNodeWithText("Associer GitHub").performScrollTo().performClick()
            until { credentials.opened.size == 1 }

            // An empty installation refresh must leave the pending GitHub link cancellable.
            val refresh = compose.runOnIdle {
                vm.viewModelScope.launch { vm.refreshInstallations() }
            }
            until { refresh.isCompleted }
            assertFalse(refresh.isCancelled)

            compose.onNodeWithText("Créer une passkey").assertIsNotEnabled()
            compose.onNodeWithText("Confirmer mon identité").assertIsNotEnabled()
            compose.onNodeWithText("Annuler la connexion").performScrollTo().performClick()
            until { !vm.state.value.busy }
            compose.onNodeWithText("Créer une passkey").assertIsEnabled()
        }

    @Test
    fun aMissingProofIsAskedForThenTheChangeGoesOn() =
        journey(
            Beacon().apply {
                signedIn = true
                proven = false
                methods += """,""" + """{"id":"hub","kind":"github","label":"alice-hub"}"""
            }
        ) { beacon, _ ->
            shown(hasContentDescription("Compte et connexion : alice@example.test"))
            compose
                .onNodeWithContentDescription("Compte et connexion : alice@example.test")
                .performClick()
            shown(hasContentDescription("Retirer GitHub · alice-hub"))
            compose.onNodeWithContentDescription("Retirer GitHub · alice-hub").performClick()
            compose.onNodeWithText("Confirmer").performClick()
            shown(hasText("C’est bien vous ?"))
            compose.onNodeWithText("Recevoir un code de confirmation").performClick()
            shown(hasText("Code de confirmation"))
            compose.onNodeWithText("Code de confirmation").performTextInput("12345678")
            compose.onNodeWithText("Confirmer").performClick()
            until {
                compose
                    .onAllNodesWithContentDescription("Retirer GitHub · alice-hub")
                    .fetchSemanticsNodes()
                    .isEmpty()
            }
            assertEquals(2, beacon.sent("/account/methods/remove").size)
            compose.onNodeWithText("C’est bien vous ?").assertDoesNotExist()
            // The last way in cannot be removed.
            compose
                .onNodeWithContentDescription("Retirer E-mail · alice@example.test")
                .assertDoesNotExist()
        }
}
