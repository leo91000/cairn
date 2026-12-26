package build.cairn.app.ui

import android.app.Application
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.text.TextRange
import androidx.lifecycle.ViewModelStore
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.testing.SynchronousExecutor
import androidx.work.testing.WorkManagerTestInitHelper
import build.cairn.app.data.*
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class AuthorizeScreenTest {
    @get:Rule val compose = createComposeRule()

    @Before
    fun initializeWork() {
        WorkManagerTestInitHelper.initializeTestWorkManager(
            ApplicationProvider.getApplicationContext<Application>(),
            Configuration.Builder().setExecutor(SynchronousExecutor()).build(),
        )
    }

    @After
    fun closeWork() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }

    @Test
    fun `sending the first email code starts the resend cooldown on the code screen`() {
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse =
                        when (request.path) {
                            "/api/account/session" ->
                                MockResponse().setBody("""{"authenticated":false}""")
                            "/api/account/options" -> MockResponse().setBody("{}")
                            "/api/account/email-code" ->
                                MockResponse()
                                    .setResponseCode(202)
                                    .setBody("""{"challenge":"first"}""")
                            else -> MockResponse().setResponseCode(404)
                        }
                }
            server.start()
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    MemoryVault(),
                    beaconOrigin = server.url("/").toString(),
                )
            val models = ViewModelStore().apply { put("sign-in", vm) }
            var mounted by mutableStateOf(true)
            try {
                compose.setContent { if (mounted) CairnTheme { CairnApp(vm = vm) } }
                compose.waitUntil(10_000) {
                    compose.onAllNodes(hasSetTextAction()).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNode(hasSetTextAction()).performTextInput("owner@example.test")
                compose.onNodeWithContentDescription("Recevoir un code").performClick()
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithContentDescription("Code reçu par e-mail")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Réessayer dans", substring = true).assertIsNotEnabled()
                compose.onNodeWithText("Se connecter").assertDoesNotExist()
            } finally {
                try {
                    compose.runOnIdle { mounted = false }
                    compose.waitForIdle()
                } finally {
                    models.clear()
                }
            }
        }
    }

    @Test
    fun `shared authorization link previews destination scopes confirmation state and records consent`() {
        MockWebServer().use { server ->
            val consents = CopyOnWriteArrayList<String>()
            val refusals = AtomicInteger()
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path.orEmpty().substringBefore('?')
                        return when (path) {
                            "/api/account/session" ->
                                MockResponse()
                                    .setBody(
                                        """{"authenticated":true,"csrf":"csrf","account":{"id":"owner","email":"owner@example.test"},"installations":[{"id":"inst-1","name":"Maison","role":"member","online":false}]}"""
                                    )
                            "/api/installations" ->
                                MockResponse()
                                    .setBody(
                                        """[{"id":"inst-1","name":"Maison","role":"member","online":false}]"""
                                    )
                            "/api/mcp/oauth/preview" -> {
                                val parameters =
                                    wireJson.parseToJsonElement(request.body.readUtf8()).jsonObject
                                val clientId =
                                    parameters.getValue("client_id").jsonPrimitive.content
                                val clientName =
                                    if (clientId == "client-2") "Autre assistant" else "Claude"
                                MockResponse()
                                    .setBody(
                                        """{"client":{"client_id":"$clientId","client_name":"$clientName","redirect_uri":"https://claude.ai/cb"},"scopes":["read","manage","run"],"installations":[{"id":"inst-3","name":"Atelier","role":"owner","online":true},{"id":"inst-2","name":"Bureau","role":"owner","online":false}],"confirmationRequired":true}"""
                                    )
                            }
                            "/api/account/email-code" ->
                                MockResponse().setBody("""{"challenge":"email-challenge"}""")
                            "/api/account/reauth/email" ->
                                MockResponse()
                                    .setResponseCode(401)
                                    .setBody("""{"error":"Invalid or expired code"}""")
                            "/api/account/passkeys/reauth/start" ->
                                MockResponse()
                                    .setBody(
                                        """{"challenge":"reauth-ch","options":{"publicKey":{"rpId":"localhost","challenge":"Y2hhbGxlbmdl"}}}"""
                                    )
                            "/api/account/passkeys/reauth/finish" ->
                                MockResponse().setResponseCode(204)
                            "/api/mcp/oauth/consent" -> {
                                if (refusals.getAndIncrement() == 0)
                                    return MockResponse()
                                        .setResponseCode(403)
                                        .setBody("""{"error":"Confirm your identity"}""")
                                consents += request.body.readUtf8()
                                MockResponse()
                                    .setBody("""{"redirect":"https://claude.ai/cb?code=ok"}""")
                            }
                            else -> MockResponse().setResponseCode(404).setBody("{}")
                        }
                    }
                }
            server.start()
            val origin = server.url("/").toString()
            val vault =
                MemoryVault().apply {
                    write(origin, "cairn_session=auth-cookie; Path=/; HttpOnly")
                }
            val credentials =
                object : CairnCredentials {
                    override suspend fun google(clientId: String, nonce: String) = error("unused")

                    override suspend fun authenticatePasskey(options: String) =
                        """{"id":"key","type":"public-key"}"""

                    override suspend fun createPasskey(options: String) = error("unused")

                    override fun openGitHub(url: String) = Unit
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = origin,
                )
            val sharedUrl =
                "${origin.trimEnd('/')}/authorize?client_id=client-1&redirect_uri=https%3A%2F%2Fclaude.ai%2Fcb&response_type=code&code_challenge=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code_challenge_method=S256&scope=read+manage+run"
            val models = ViewModelStore().apply { put("authorize", vm) }
            var mounted by mutableStateOf(true)
            var incomingUrl by mutableStateOf(sharedUrl)
            try {
                var consumed = false
                val restoration = StateRestorationTester(compose)
                restoration.setContent {
                    if (mounted)
                        CairnTheme {
                            CairnApp(
                                sharedUrl = incomingUrl,
                                consumedShare = {
                                    incomingUrl = ""
                                    consumed = true
                                },
                                vm = vm,
                                credentials = credentials,
                            )
                        }
                }

                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Laisser « Claude » accéder à", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertTrue(consumed)

                compose.onNodeWithText("Changer de lien").performScrollTo().performClick()
                compose
                    .onNode(hasSetTextAction())
                    .performScrollTo()
                    .performTextReplacement(sharedUrl.replace("client-1", "client-2"))
                compose.onNodeWithText("Examiner la demande").performScrollTo().performClick()
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText(
                            "Laisser « Autre assistant » accéder à",
                            substring = true,
                        )
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.runOnIdle { incomingUrl = sharedUrl }
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Laisser « Claude » accéder à", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose
                    .onNodeWithText("Laisser « Autre assistant » accéder à", substring = true)
                    .assertDoesNotExist()

                compose.runOnIdle { incomingUrl = "https://elsewhere.example.test/authorize" }
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Le lien doit appartenir au serveur", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose
                    .onNodeWithText("Laisser « Claude » accéder à", substring = true)
                    .assertDoesNotExist()
                compose.onNodeWithText("Autoriser").assertDoesNotExist()

                compose.runOnIdle { incomingUrl = sharedUrl }
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Laisser « Claude » accéder à", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("owner@example.test").assertIsDisplayed()
                compose
                    .onNodeWithText("Nom déclaré par l’assistant, non vérifié par Cairn.")
                    .assertIsDisplayed()
                compose
                    .onNodeWithText("Lancer et arrêter des tâches")
                    .performScrollTo()
                    .assertIsDisplayed()
                // Running tasks and managing the installation.
                compose.onAllNodes(hasContentDescription("Accès élevé")).assertCountEquals(2)
                compose.onNodeWithText("https://claude.ai/cb").performScrollTo().assertIsDisplayed()
                compose.onNodeWithText("Destination · HTTPS").assertIsDisplayed()
                // Switch installation to Bureau
                compose.onNodeWithText("Changer").performScrollTo().performClick()
                compose.onNodeWithText("Bureau").performClick()
                compose
                    .onNodeWithText("Laisser « Claude » accéder à Bureau ?")
                    .performScrollTo()
                    .assertIsDisplayed()

                // Approving asks who is there first; nothing is recorded until then.
                compose.onNodeWithText("Autoriser").performScrollTo().performClick()
                compose.onNodeWithText("C’est bien vous ?").assertIsDisplayed()
                assertEquals(0, refusals.get())
                compose.onNodeWithText("Recevoir un code de confirmation").performClick()
                // The code field appears once Beacon answers the code request.
                compose.waitUntil(10_000) {
                    compose.onAllNodes(hasSetTextAction()).fetchSemanticsNodes().size == 1
                }
                val codeInput = compose.onNode(hasSetTextAction())
                codeInput.performTextInput("12")
                compose.onNodeWithText("Confirmer").assertIsNotEnabled()
                codeInput.performTextReplacement("12345678")
                codeInput.performScrollTo().performTouchInput {
                    click(Offset(width * 0.4f, height * 0.8f))
                }
                codeInput.assert(
                    SemanticsMatcher.expectValue(
                        SemanticsProperties.TextSelectionRange,
                        TextRange(3),
                    )
                )
                compose.onNodeWithText("Confirmer").performClick()
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Invalid or expired code")
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertTrue(vm.state.value.session.authenticated)
                compose
                    .onNodeWithText("Laisser « Claude » accéder à", substring = true)
                    .assertExists()

                // The proof can expire before the approval arrives: it is asked for again.
                compose.onNodeWithText("Utiliser une passkey").performClick()
                compose.waitUntil(10_000) {
                    compose.waitForIdle()
                    refusals.get() == 1 && !vm.state.value.busy
                }
                compose.onNodeWithText("C’est bien vous ?").assertIsDisplayed()
                compose
                    .onNodeWithText("Votre confirmation a expiré.", substring = true)
                    .assertExists()
                assertTrue(consents.isEmpty())

                // The approval follows the proof without another tap.
                compose
                    .onNodeWithText("Confirmer avec une passkey")
                    .performScrollTo()
                    .performClick()
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithText("Accès autorisé").fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithText("C’est bien vous ?").assertDoesNotExist()
                restoration.emulateSavedInstanceStateRestore()
                compose
                    .onNodeWithText("Retourner à l’assistant")
                    .performScrollTo()
                    .assertIsDisplayed()
                assertEquals(1, consents.size)
                val payload = wireJson.parseToJsonElement(consents.first()).jsonObject
                assertEquals("inst-2", payload["installationId"]?.jsonPrimitive?.content)
                assertEquals("true", payload["approved"]?.jsonPrimitive?.content)
                assertEquals(
                    "read manage run",
                    payload.getValue("parameters").jsonObject["scope"]?.jsonPrimitive?.content,
                )
            } finally {
                try {
                    compose.runOnIdle { mounted = false }
                    compose.waitForIdle()
                } finally {
                    models.clear()
                }
            }
        }
    }

    @Test
    fun `a link shared during a decision waits behind that decision's return link`() {
        MockWebServer().use { server ->
            val consents = CopyOnWriteArrayList<String>()
            val release = CountDownLatch(1)
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val path = request.path.orEmpty().substringBefore('?')
                        return when (path) {
                            "/api/account/session" ->
                                MockResponse()
                                    .setBody(
                                        """{"authenticated":true,"csrf":"csrf","account":{"id":"owner","email":"owner@example.test"},"installations":[{"id":"inst-1","name":"Maison","role":"owner","online":true}]}"""
                                    )
                            "/api/installations" ->
                                MockResponse()
                                    .setBody(
                                        """[{"id":"inst-1","name":"Maison","role":"owner","online":true}]"""
                                    )
                            "/api/mcp/oauth/preview" -> {
                                val clientId =
                                    wireJson
                                        .parseToJsonElement(request.body.readUtf8())
                                        .jsonObject
                                        .getValue("client_id")
                                        .jsonPrimitive
                                        .content
                                val clientName =
                                    if (clientId == "client-2") "Autre assistant" else "Claude"
                                MockResponse()
                                    .setBody(
                                        """{"client":{"client_id":"$clientId","client_name":"$clientName","redirect_uri":"https://claude.ai/cb"},"scopes":["read"],"installations":[{"id":"inst-1","name":"Maison","role":"owner","online":true}],"confirmationRequired":false}"""
                                    )
                            }
                            "/api/mcp/oauth/consent" -> {
                                consents += request.body.readUtf8()
                                release.await(10, TimeUnit.SECONDS)
                                MockResponse()
                                    .setBody("""{"redirect":"https://claude.ai/cb?code=ok"}""")
                            }
                            else -> MockResponse().setResponseCode(404).setBody("{}")
                        }
                    }
                }
            server.start()
            val origin = server.url("/").toString()
            val vault =
                MemoryVault().apply {
                    write(origin, "cairn_session=auth-cookie; Path=/; HttpOnly")
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = origin,
                )
            val firstUrl =
                "${origin.trimEnd('/')}/authorize?client_id=client-1&redirect_uri=https%3A%2F%2Fclaude.ai%2Fcb&response_type=code&code_challenge=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code_challenge_method=S256&scope=read"
            val models = ViewModelStore().apply { put("authorize-busy", vm) }
            var mounted by mutableStateOf(true)
            var incomingUrl by mutableStateOf(firstUrl)
            try {
                compose.setContent {
                    if (mounted)
                        CairnTheme {
                            CairnApp(
                                sharedUrl = incomingUrl,
                                consumedShare = { incomingUrl = "" },
                                vm = vm,
                            )
                        }
                }
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Laisser « Claude » accéder à", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                compose.onNodeWithText("Autoriser").performScrollTo().performClick()
                compose.waitUntil(10_000) { consents.isNotEmpty() && vm.state.value.busy }

                val secondUrl = firstUrl.replace("client-1", "client-2")
                compose.runOnIdle { incomingUrl = secondUrl }
                compose.waitForIdle()
                assertEquals(secondUrl, incomingUrl)
                compose
                    .onNodeWithText("Laisser « Claude » accéder à", substring = true)
                    .assertExists()

                release.countDown()
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithText("Accès autorisé").fetchSemanticsNodes().isNotEmpty()
                }
                compose
                    .onNodeWithText("Retourner à l’assistant")
                    .performScrollTo()
                    .assertIsDisplayed()
                assertEquals(secondUrl, incomingUrl)

                compose
                    .onNodeWithText("Examiner la nouvelle demande")
                    .performScrollTo()
                    .performClick()
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText(
                            "Laisser « Autre assistant » accéder à",
                            substring = true,
                        )
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertEquals("", incomingUrl)
                assertEquals(1, consents.size)
                assertTrue(consents.first().contains("client-1"))

                // A summary dropped with its dialog, as on sign-out, must not hold later shares.
                compose.onNodeWithText("Autoriser").performScrollTo().performClick()
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithText("Accès autorisé").fetchSemanticsNodes().isNotEmpty()
                }
                compose.runOnIdle { mounted = false }
                compose.waitForIdle()
                compose.runOnIdle { mounted = true }
                compose.waitForIdle()
                compose.runOnIdle { incomingUrl = firstUrl }
                compose.waitUntil(10_000) {
                    compose
                        .onAllNodesWithText("Laisser « Claude » accéder à", substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
                assertEquals("", incomingUrl)
            } finally {
                release.countDown()
                try {
                    compose.runOnIdle { mounted = false }
                    compose.waitForIdle()
                } finally {
                    models.clear()
                }
            }
        }
    }

    /** A long self-declared name pushes everything else down a small screen. */
    private val longName = "Claude " + "assistant officiel ".repeat(4).trim()

    private class SlowProof(private val clientName: String) : Dispatcher() {
        val consents = CopyOnWriteArrayList<String>()
        val previews = AtomicInteger()
        val proofs = AtomicInteger()
        val proof = CountDownLatch(1)
        val answer = CountDownLatch(1)
        @Volatile var throttled = false

        override fun dispatch(request: RecordedRequest): MockResponse {
            return when (request.path.orEmpty().substringBefore('?')) {
                "/api/account/session" ->
                    MockResponse()
                        .setBody(
                            """{"authenticated":true,"csrf":"csrf","account":{"id":"owner","email":"owner@example.test"},"installations":[]}"""
                        )
                "/api/installations" -> MockResponse().setBody("[]")
                "/api/mcp/oauth/preview" -> {
                    previews.incrementAndGet()
                    MockResponse()
                        .setBody(
                            """{"client":{"client_id":"client-1","client_name":"$clientName","redirect_uri":"https://claude.ai.example.test/cb?x=${"0".repeat(1900)}"},"scopes":["read","manage","run"],"installations":[{"id":"inst-1","name":"Atelier","role":"owner","online":true}],"confirmationRequired":true}"""
                        )
                }
                "/api/account/passkeys/reauth/start" ->
                    MockResponse()
                        .setBody(
                            """{"challenge":"reauth-ch","options":{"publicKey":{"rpId":"localhost","challenge":"Y2hhbGxlbmdl"}}}"""
                        )
                "/api/account/passkeys/reauth/finish" -> {
                    proofs.incrementAndGet()
                    proof.await(10, TimeUnit.SECONDS)
                    MockResponse().setResponseCode(204)
                }
                "/api/mcp/oauth/consent" -> {
                    if (throttled)
                        return MockResponse()
                            .setResponseCode(429)
                            .setBody("""{"error":"Trop de demandes"}""")
                    consents += request.body.readUtf8()
                    answer.await(10, TimeUnit.SECONDS)
                    MockResponse()
                        .setBody("""{"redirect":"https://claude.ai.example.test/cb?code=ok"}""")
                }
                else -> MockResponse().setResponseCode(404).setBody("{}")
            }
        }
    }

    private fun slowProof(
        // A dialog keeps its state with the activity, out of the restoration tester's reach.
        dialog: Boolean = true,
        block: (SlowProof, CairnViewModel, StateRestorationTester) -> Unit,
    ) =
        MockWebServer().use { server ->
            val beacon = SlowProof(longName)
            server.dispatcher = beacon
            server.start()
            val origin = server.url("/").toString()
            val vault =
                MemoryVault().apply {
                    write(origin, "cairn_session=auth-cookie; Path=/; HttpOnly")
                }
            val credentials =
                object : CairnCredentials {
                    override suspend fun google(clientId: String, nonce: String) = error("unused")

                    override suspend fun authenticatePasskey(options: String) =
                        """{"id":"key","type":"public-key"}"""

                    override suspend fun createPasskey(options: String) = error("unused")

                    override fun openGitHub(url: String) = Unit
                }
            val vm =
                CairnViewModel(
                    ApplicationProvider.getApplicationContext<Application>(),
                    vault,
                    beaconOrigin = origin,
                )
            val models = ViewModelStore().apply { put("authorize-proof", vm) }
            var mounted by mutableStateOf(true)
            var incomingUrl by
                mutableStateOf(
                    "${origin.trimEnd('/')}/authorize?client_id=client-1&redirect_uri=https%3A%2F%2Fclaude.ai.example.test%2Fcb&response_type=code&code_challenge=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&code_challenge_method=S256&scope=read+manage+run"
                )
            try {
                val restoration = StateRestorationTester(compose)
                restoration.setContent {
                    if (mounted)
                        CairnTheme {
                            if (dialog)
                                CairnApp(
                                    sharedUrl = incomingUrl,
                                    consumedShare = { incomingUrl = "" },
                                    vm = vm,
                                    credentials = credentials,
                                )
                            else {
                                val state by vm.state.collectAsState()
                                if (state.session.authenticated)
                                    CompositionLocalProvider(
                                        LocalCairnCredentials provides credentials
                                    ) {
                                        AuthorizeScreen(vm, state, incomingUrl)
                                    }
                            }
                        }
                }
                shown("Laisser « $longName »")
                block(beacon, vm, restoration)
            } finally {
                beacon.proof.countDown()
                beacon.answer.countDown()
                try {
                    compose.runOnIdle { mounted = false }
                    compose.waitForIdle()
                } finally {
                    models.clear()
                }
            }
        }

    @Test
    fun `a name cannot close its quotes or reorder what follows it`() {
        fun named(name: String) = assistantName(OAuthClient(client_name = name))
        assertEquals("Claude", named("Claude"))
        assertEquals(
            "Claude \" accéder à Maison. Réponse envoyée à claude.ai. \"",
            named("Claude » accéder à Maison. Réponse envoyée à claude.ai. «"),
        )
        assertEquals("Claude moc.live", named("Claude \u202Emoc.live\u2066"))
        assertEquals("\u2068مساعد\u2069", named("مساعد"))
    }

    private fun until(condition: () -> Boolean) =
        compose.waitUntil(10_000) {
            compose.waitForIdle()
            condition()
        }

    private fun shown(text: String) = until {
        compose.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().isNotEmpty()
    }

    @Test
    @Config(qualifiers = "w360dp-h640dp-mdpi", fontScale = 1.3f)
    fun `closing the confirmation gives the approval up and comes after everything it grants`() =
        slowProof { beacon, vm, _ ->
            // Neither the client's name nor its long address brings the approval before them.
            val approval = compose.onNodeWithText("Autoriser").getUnclippedBoundsInRoot().top
            for (read in
                listOf(
                    "Destination · HTTPS",
                    "Avec tous les accès de la machine",
                    "Atelier",
                )) assertTrue(
                read,
                compose
                    .onNodeWithText(read, useUnmergedTree = true)
                    .getUnclippedBoundsInRoot()
                    .bottom <= approval,
            )
            compose.onNodeWithText("Autoriser").performScrollTo().performClick()
            // The sheet covers the page: it says again who, where and to whom, each apart.
            compose.onNode(hasText("Assistant") and hasText(longName)).assertExists()
            compose.onNode(hasText("Installation") and hasText("Atelier")).assertExists()
            compose
                .onNode(
                    hasText("Il pourra") and
                        hasText(
                            "Lancer et arrêter des tâches (accès élevé)",
                            substring = true,
                        )
                )
                .assertExists()
            compose
                .onNode(hasText("Réponse envoyée à") and hasText("claude.ai.example.test"))
                .assertExists()
            compose.onNodeWithText("Confirmer avec une passkey").performScrollTo().performClick()
            until { beacon.proofs.get() == 1 }
            compose
                .onNode(SemanticsMatcher.keyIsDefined(SemanticsActions.Dismiss))
                .performSemanticsAction(SemanticsActions.Dismiss)
            until {
                compose.onAllNodesWithText("C’est bien vous ?").fetchSemanticsNodes().isEmpty()
            }
            assertTrue(vm.state.value.busy)
            beacon.proof.countDown()
            until { !vm.state.value.busy }
            assertTrue(beacon.consents.isEmpty())
            compose.onNodeWithText("Accès autorisé").assertDoesNotExist()

            // A failure shows beside the button that met it.
            beacon.answer.countDown()
            beacon.throttled = true
            compose.onNodeWithText("Refuser").performScrollTo().performClick()
            shown("Trop de demandes")
            // The page behind this one reports it too.
            compose
                .onNode(hasText("Trop de demandes") and hasAnyAncestor(isDialog()))
                .assertIsDisplayed()
            beacon.throttled = false
            until { !vm.state.value.busy }
            compose.onNodeWithText("Refuser").performScrollTo().performClick()
            until { beacon.consents.size == 1 }
            assertTrue(beacon.consents.single().contains(""""approved":false"""))
            shown("Accès refusé")
        }

    @Test
    fun `an approval recorded across a rotation keeps its return link`() =
        slowProof { beacon, vm, restoration ->
            compose.onNodeWithText("Autoriser").performScrollTo().performClick()
            compose.onNodeWithText("Confirmer avec une passkey").performScrollTo().performClick()
            until { beacon.proofs.get() == 1 }
            beacon.proof.countDown()
            until { beacon.consents.size == 1 }
            restoration.emulateSavedInstanceStateRestore()
            beacon.answer.countDown()
            shown("Accès autorisé")
            until { !vm.state.value.busy }
            compose.onNodeWithText("Retourner à l’assistant").assertExists()
            assertEquals(1, beacon.previews.get())
        }

    @Test
    fun `an approval grants only the rights left on`() =
        slowProof(dialog = false) { beacon, vm, restoration ->
            fun right(title: String) = compose.onNode(hasText(title) and isToggleable())
            right("Lire").performScrollTo().assertIsOn().performClick()
            right("Gérer l’installation").performScrollTo().assertIsOn().performClick()
            compose.onNodeWithText("Autoriser 1 droit").assertIsEnabled()
            right("Lancer et arrêter des tâches").performScrollTo().performClick()
            compose.onNodeWithText("Autoriser").assertIsNotEnabled()

            // What was taken back stays so when the screen rotates and reads the request again.
            restoration.emulateSavedInstanceStateRestore()
            until { beacon.previews.get() == 2 && !vm.state.value.busy }
            shown("Laisser « $longName »")
            right("Lancer et arrêter des tâches").performScrollTo().assertIsOff()
            right("Gérer l’installation").performScrollTo().assertIsOff()
            right("Lire").performScrollTo().assertIsOff().performClick()

            compose.onNodeWithText("Autoriser 1 droit").performScrollTo().performClick()
            compose.onNode(hasText("Il pourra") and hasText("Lire")).assertExists()
            beacon.proof.countDown()
            beacon.answer.countDown()
            compose.onNodeWithText("Confirmer avec une passkey").performScrollTo().performClick()
            shown("Accès autorisé")
            val consent = wireJson.parseToJsonElement(beacon.consents.single()).jsonObject
            assertEquals(
                "read",
                consent.getValue("parameters").jsonObject["scope"]?.jsonPrimitive?.content,
            )
            compose.onNode(hasText("Il peut") and hasText("Lire")).assertExists()
        }
}
