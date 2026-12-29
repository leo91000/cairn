package build.cairn.app.ui

import androidx.compose.ui.test.*
import build.cairn.app.data.CairnApi
import build.cairn.app.data.Chat
import build.cairn.app.data.ConversationExecution
import build.cairn.app.data.SessionVault
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import okhttp3.mockwebserver.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class GithubLinksTest : GithubLinksCases() {
    @Test
    fun unavailableRetryStaysBusyUntilTheFreshObservationArrives() {
        val id = "2a8c541e-da31-5626-abc9-62a7fb054a7b"
        val project = "ee01d0bc-fec6-443a-b926-9574e3f78e62"
        val chat =
            Chat(
                id = id,
                title = "Release",
                revision = "original",
                execution = ConversationExecution(chatId = id, status = "succeeded"),
            )
        val release = CountDownLatch(1)
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val fields =
                            when {
                                request.method == "POST" ->
                                    """"status":"unknown","unavailable":false"""
                                request.sequenceNumber == 0 && server.requestCount == 1 ->
                                    """"status":"unknown","unavailable":true"""
                                else -> {
                                    release.await(15, TimeUnit.SECONDS)
                                    """"status":"open","observedAt":12345,"unavailable":false"""
                                }
                            }
                        return MockResponse()
                            .setBody(
                                """{"links":[{"chatId":"$id","projectId":"$project","repository":"org/one","number":42,"kind":"issue","blocking":[],"events":[],"alerts":[],$fields}],"projects":[]}"""
                            )
                    }
                }
            server.start()
            val vault =
                object : SessionVault {
                    override fun read(origin: String): String? = null

                    override fun write(origin: String, cookie: String?) {}
                }
            val api = CairnApi(server.url("/"), vault).apply { csrf = "fixture" }
            fun visible(text: String) {
                compose.waitUntil(10000) {
                    compose
                        .onAllNodesWithText(text, substring = true)
                        .fetchSemanticsNodes()
                        .isNotEmpty()
                }
            }
            compose.setContent { CairnTheme { ConversationGithubLinks(api, chat, true) {} } }
            try {
                visible("Vérifiez l’accès à GitHub")
                compose.onNodeWithText("Actualiser").performScrollTo().performClick()
                visible("Actualisation en cours")
                compose.onNodeWithText("Actualiser").assertIsNotEnabled()
            } finally {
                release.countDown()
            }
            visible("Ouvert · Vérifié")
            compose.onNodeWithText("Actualiser").assertIsEnabled()
        }
    }
}
