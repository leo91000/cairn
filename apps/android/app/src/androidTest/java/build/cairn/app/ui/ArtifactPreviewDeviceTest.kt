package build.cairn.app.ui

import android.app.Application
import android.app.Instrumentation
import android.content.Intent
import android.graphics.Color
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import androidx.test.platform.app.InstrumentationRegistry
import build.cairn.app.data.CairnApi
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.SessionVault
import java.io.File
import java.util.concurrent.TimeUnit
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Real WebView decoding and resource blocking, which Robolectric cannot exercise. */
@RunWith(AndroidJUnit4::class)
class ArtifactPreviewDeviceTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun liveManagementOpensSharesRevokesAndStopsThePreview() {
        val chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1"
        val id = "a".repeat(32)
        val address = "https://$id.live.example/_live/enter#"
        val actions = java.util.concurrent.CopyOnWriteArrayList<String>()
        val opened = java.util.concurrent.atomic.AtomicReference<String>()
        val vault =
            object : SessionVault {
                override fun read(origin: String): String? = null

                override fun write(origin: String, cookie: String?) {}
            }
        MockWebServer().use { server ->
            server.dispatcher =
                object : Dispatcher() {
                    var shared = false
                    var stopped = false

                    override fun dispatch(request: RecordedRequest): MockResponse {
                        val body = org.json.JSONObject(request.body.readUtf8())
                        if (
                            request.method != "POST" ||
                                request.path !=
                                    "/api/installations/sample/api/chats/$chatId/live" ||
                                body.getString("chatId") != chatId
                        )
                            return MockResponse().setResponseCode(400)
                        val action = body.getString("action")
                        if (action != "list" && body.getString("id") != id)
                            return MockResponse().setResponseCode(400)
                        actions.add(action)
                        val result =
                            when (action) {
                                "list" ->
                                    if (stopped) """{"sessions":[]}"""
                                    else
                                        """{"sessions":[{"id":"$id","kind":"web","title":"Dashboard","ready":true,"remaining":100,"shared":$shared,"controlled":false}]}"""
                                "open" -> """{"url":"${address}open"}"""
                                "share" -> {
                                    shared = true
                                    """{"url":"${address}share"}"""
                                }
                                "revoke" -> {
                                    shared = false
                                    "{}"
                                }
                                "stop" -> {
                                    stopped = true
                                    "{}"
                                }
                                else -> return MockResponse().setResponseCode(400)
                            }
                        return MockResponse().setBody(result)
                    }
                }
            server.start()
            val api = CairnApi(server.url("/"), vault, installationId = "sample")
            val handler =
                object : UriHandler {
                    override fun openUri(uri: String) {
                        opened.set(uri)
                    }
                }
            compose.setContent {
                CompositionLocalProvider(LocalUriHandler provides handler) {
                    CairnTheme("light") { LiveSessions({ api }, chatId) {} }
                }
            }
            fun click(label: String) {
                val matcher = hasText(label) and isEnabled()
                compose.waitUntil(10000) {
                    compose.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNode(matcher).performScrollTo().performClick()
            }
            click("Ouvrir")
            compose.waitUntil(10000) { opened.get() != null }
            assertEquals("${address}open", opened.get())
            click("Partager")
            assertEquals(listOf("list", "open"), actions.toList())
            click("Créer un lien à usage unique")
            click("Révoquer les accès")
            click("Arrêter")
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Dashboard").fetchSemanticsNodes().isEmpty()
            }
            assertEquals(
                listOf("list", "open", "share", "list", "revoke", "list", "stop", "list"),
                actions.toList(),
            )
        }
    }

    @Test
    fun previewApkOffersTheAndroidInstallerWithReadAccess() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val vm =
            ViewModelProvider(
                compose.activity,
                viewModelFactory { initializer { CairnViewModel(application, beaconOrigin = "") } },
            )[CairnViewModel::class.java]
        val directory = File(application.cacheDir, "cairn-files").apply { mkdirs() }
        val apk = File.createTempFile("preview", ".apk", directory).apply { writeText("fixture") }
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val launched = java.util.concurrent.atomic.AtomicReference<Intent>()
        val monitor =
            object : Instrumentation.ActivityMonitor() {
                override fun onStartActivity(intent: Intent): Instrumentation.ActivityResult? {
                    if (intent.action != Intent.ACTION_CHOOSER) return null
                    @Suppress("DEPRECATION")
                    launched.set(intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT))
                    return Instrumentation.ActivityResult(0, null)
                }
            }
        instrumentation.addMonitor(monitor)
        try {
            compose.setContent {
                CairnTheme("light") {
                    FilePreview(
                        vm,
                        "",
                        "preview.apk",
                        "application/octet-stream",
                        "file",
                        apk.path,
                    ) {}
                }
            }
            compose.onNodeWithContentDescription("Options du fichier").performClick()
            val install = compose.onNodeWithText("Installer l’APK")
            compose.waitUntil(10000) {
                install.fetchSemanticsNode().config.contains(SemanticsActions.OnClick) &&
                    !install.fetchSemanticsNode().config.contains(SemanticsProperties.Disabled)
            }
            install.performClick()
            compose.waitUntil(10000) { launched.get() != null }
            val intent = launched.get()
            assertEquals(Intent.ACTION_VIEW, intent.action)
            assertEquals("application/vnd.android.package-archive", intent.type)
            assertEquals("content", intent.data?.scheme)
            assertTrue(intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
            assertEquals(intent.data, intent.clipData?.getItemAt(0)?.uri)
        } finally {
            instrumentation.removeMonitor(monitor)
            apk.delete()
        }
    }

    @Test
    fun confirmSingleSelectionAndClear() {
        val application = ApplicationProvider.getApplicationContext<Application>()
        val vm =
            ViewModelProvider(
                compose.activity,
                viewModelFactory { initializer { CairnViewModel(application, beaconOrigin = "") } },
            )[CairnViewModel::class.java]
        compose.checkArtifactDeletion(vm)
    }

    @Test
    fun gifPreviewAnimatesInTheFileViewer() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val application = ApplicationProvider.getApplicationContext<Application>()
        val file = File(application.cacheDir, "device-preview.gif")
        instrumentation.context.assets.open("animated.gif").use { input ->
            file.outputStream().use { input.copyTo(it) }
        }
        val vm =
            ViewModelProvider(
                compose.activity,
                viewModelFactory { initializer { CairnViewModel(application, beaconOrigin = "") } },
            )[CairnViewModel::class.java]
        try {
            compose.setContent {
                CairnTheme("light") {
                    FilePreview(vm, "", "animated.gif", "image/gif", "image", file.path) {}
                }
            }
            compose.waitUntil(15000) { screenContains(Color.RED) }
            compose.waitUntil(15000) { screenContains(Color.BLUE) }
            val originalPixels = screenColorCount(Color.RED, Color.BLUE)
            compose.onNodeWithTag("artifact-image-gestures").performTouchInput {
                pinch(
                    start0 = Offset(width * .4f, centerY),
                    end0 = Offset(width * .15f, centerY),
                    start1 = Offset(width * .6f, centerY),
                    end1 = Offset(width * .85f, centerY),
                    durationMillis = 500,
                )
            }
            compose.waitUntil(15000) {
                screenColorCount(Color.RED, Color.BLUE) > originalPixels * 2
            }
            compose.onNodeWithTag("artifact-image-gestures").performTouchInput { swipeLeft() }
            compose.waitForIdle()
            assertTrue(screenColorCount(Color.RED, Color.BLUE) > originalPixels * 2)
            compose.onNodeWithContentDescription("Ajuster à l’écran").performClick()
            compose.onNodeWithTag("artifact-image-gestures").performTouchInput {
                pinch(
                    start0 = Offset(centerX, height * .4f),
                    end0 = Offset(centerX, height * .2f),
                    start1 = Offset(centerX, height * .6f),
                    end1 = Offset(centerX, height * .8f),
                    durationMillis = 500,
                )
            }
            compose.waitUntil(15000) {
                screenColorCount(Color.RED, Color.BLUE) > originalPixels * 2
            }
        } finally {
            file.delete()
        }
    }

    @Test
    @SdkSuppress(minSdkVersion = 29)
    fun htmlRendererLossKeepsTheViewerOpen() {
        compose.setContent {
            InertWebPage("<body style='background:lime'>Document</body>", "document.html")
        }
        compose.waitUntil(15000) { screenContains(Color.GREEN) }

        interruptRendererAndRetry()
        compose.waitUntil(15000) { screenContains(Color.GREEN) }
    }

    @Test
    @SdkSuppress(minSdkVersion = 29)
    fun interruptedVectorPreviewCanBeRetriedByTouch() {
        val file = File(compose.activity.cacheDir, "interrupted.svg")
        file.writeText(
            """<svg xmlns="http://www.w3.org/2000/svg" width="160" height="160"><rect width="160" height="160" fill="red"/></svg>"""
        )
        try {
            val immersive = mutableStateOf(false)
            compose.setContent {
                FileContent(
                    file,
                    file.name,
                    "image/svg+xml",
                    "image",
                    true,
                    {},
                    ImageActions(immersive.value, { immersive.value = !immersive.value }, {}),
                )
            }
            compose.waitUntil(15000) { screenContains(Color.RED) }
            compose.onNodeWithTag("artifact-image-gestures").performTouchInput { doubleClick() }
            compose.onNodeWithText("250 %").assertExists()
            compose.onNodeWithTag("artifact-image-gestures").performTouchInput { click() }
            compose.waitUntil(5000) { immersive.value }
            interruptRendererAndRetry { assertFalse(immersive.value) }
            compose.waitUntil(15000) { screenContains(Color.RED) }
            compose.onNodeWithText("100 %").assertExists()
        } finally {
            file.delete()
        }
    }

    @androidx.annotation.RequiresApi(29)
    private fun interruptRendererAndRetry(checkInterrupted: () -> Unit = {}) {
        fun findWebView(view: View): WebView? {
            if (view is WebView) return view
            if (view is ViewGroup)
                for (i in 0 until view.childCount) {
                    findWebView(view.getChildAt(i))?.let {
                        return it
                    }
                }
            return null
        }
        compose.runOnIdle {
            val view = checkNotNull(findWebView(compose.activity.window.decorView))
            assertTrue(checkNotNull(view.webViewRenderProcess).terminate())
        }
        compose.waitUntil(15000) {
            compose.onAllNodesWithText("Aperçu interrompu").fetchSemanticsNodes().isNotEmpty()
        }
        checkInterrupted()
        compose.onNodeWithText("Réessayer").performTouchInput { click() }
    }

    @Test
    fun largeHtmlCanSwitchBetweenSourceAndPreview() {
        val file = File(compose.activity.cacheDir, "large-preview.html")
        file.writeText(
            "<body style='background:lime'>Large document<!--" + "x".repeat(450000) + "--></body>"
        )
        try {
            compose.setContent {
                CairnTheme("light") {
                    FileContent(file, file.name, "text/html", "code", true, {})
                }
            }
            repeat(2) {
                compose.waitUntil(15000) { screenContains(Color.GREEN) }
                compose.onNodeWithText("Source").performClick()
                compose.onNodeWithText("Large document", substring = true).assertExists()
                compose.onNodeWithText("Source").performClick()
            }
            compose.waitUntil(15000) { screenContains(Color.GREEN) }
        } finally {
            file.delete()
        }
    }

    @Test
    @SdkSuppress(minSdkVersion = 29)
    fun retryingAnInterruptedInlinePreviewDoesNotStartIt() {
        var paused = false
        compose.setContent {
            InlineHtmlPreview(
                "<body style='background:lime'><script>document.body.style.background='red'</script>",
                "demo.html",
                false,
                selected = true,
                pauseFollow = { paused = true },
            ) {}
        }
        compose.waitUntil(15000) { previewIsGreen() }
        interruptRendererAndRetry {
            compose.onNodeWithContentDescription("Lire l’aperçu HTML").assertDoesNotExist()
        }
        compose.waitUntil(15000) { previewIsGreen() }
        compose.onNodeWithContentDescription("Lire l’aperçu HTML").assertIsDisplayed()
        compose.runOnIdle { assertFalse(paused) }
    }

    @Test
    fun hiddenPageControlsCannotReceiveTapsDuringReveal() {
        compose.setContent {
            InlineHtmlPreview(
                "<body style='background:lime'><script>document.body.style.background='red';" +
                    "window.onpointerdown=()=>document.body.style.background='blue'</script>",
                "demo.html",
                false,
                selected = true,
                pauseFollow = {},
            ) {}
        }
        compose.waitUntil(15000) { previewIsGreen() }
        fun tapCorner() {
            compose.onRoot().performTouchInput {
                click(previewCorner(width))
            }
        }
        compose.mainClock.autoAdvance = false
        try {
            compose.onNodeWithContentDescription("Lire l’aperçu HTML").performClick()
            // Advance just until the live page appears at the centre.
            compose.waitUntil(15000) {
                compose.mainClock.advanceTimeByFrame()
                screenContains(Color.RED)
            }
            if (android.animation.ValueAnimator.areAnimatorsEnabled()) {
                assertTrue("The corner must still show the preview", previewIsGreen())
                tapCorner()
            }
        } finally {
            compose.mainClock.autoAdvance = true
        }
        compose.waitForIdle()
        compose.waitUntil(15000) { !previewIsGreen() }
        assertTrue(screenContains(Color.RED))
        tapCorner()
        compose.waitUntil(15000) { screenContains(Color.BLUE) }
    }

    @Test
    fun inlineHtmlStartsInertAndReturnsToStaticContentOnStop() {
        var paused = false
        var opened = false
        val selected = mutableStateOf(true)
        compose.setContent {
            InlineHtmlPreview(
                "<body style='background:lime'><script>document.body.style.background='red'</script>",
                "demo.html",
                false,
                selected = selected.value,
                pauseFollow = { paused = true },
            ) {
                opened = true
            }
        }
        compose.waitUntil(15000) { previewIsGreen() }
        compose.onNodeWithContentDescription("Ouvrir demo.html").performClick()
        compose.runOnIdle {
            assertTrue(opened)
            assertFalse(paused)
        }
        compose.onNodeWithContentDescription("Lire l’aperçu HTML").performClick()
        compose.runOnIdle { assertTrue(paused) }
        compose.waitUntil(15000) { screenContains(Color.RED) }
        compose.runOnIdle { selected.value = false }
        compose.onNodeWithContentDescription("Arrêter").assertDoesNotExist()
        compose.runOnIdle { selected.value = true }
        compose.waitUntil(15000) { previewIsGreen() }
        compose.onNodeWithContentDescription("Lire l’aperçu HTML").performClick()
        compose.waitUntil(15000) { screenContains(Color.RED) }
        compose.onNodeWithContentDescription("Arrêter").performClick()
        compose.waitUntil(15000) { previewIsGreen() }
    }

    // Check the actual tap position. The wave can already cover the inner quarter of the page.
    private fun previewCorner(width: Int) = Offset(width * .12f, 275f * compose.density.density)

    // The inert preview is dimmed. Check its hue away from the glass control.
    private fun previewIsGreen(): Boolean {
        val bitmap =
            InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot()
                ?: return false
        try {
            val corner = previewCorner(bitmap.width)
            val sample = bitmap.getPixel(corner.x.toInt(), corner.y.toInt())
            return Color.green(sample) > 140 && Color.red(sample) < 70 && Color.blue(sample) < 70
        } finally {
            bitmap.recycle()
        }
    }

    @Test
    fun htmlRendersWithoutExecutingScriptsOrLoadingNetworkResources() {
        MockWebServer().use { server ->
            server.start()
            compose.setContent {
                InertWebPage(
                    "<body style='margin:0;background:lime'>" +
                        "<script>document.body.style.background='red'</script>" +
                        "<img src='${server.url("/tracker")}'><h1>Offline preview</h1>",
                    "preview.html",
                )
            }
            compose.waitUntil(15000) { screenContains(Color.GREEN) }
            assertNull(server.takeRequest(1, TimeUnit.SECONDS))
            assertFalse(screenContains(Color.RED))
        }
    }

    @Test
    fun interactiveHtmlRunsInAnOpaqueOriginAndReloads() {
        val file = File(compose.activity.cacheDir, "interactive.HTM")
        file.writeText(
            "<!doctype html><style>html,body{margin:0;height:100%}</style><body>" +
                "<!--" +
                "x".repeat(2_800_000) +
                "--><script>" +
                "let ok = origin === 'null';" +
                "try { localStorage.length; ok = false } catch (e) {}" +
                "try { document.cookie = 'probe=1'; if (document.cookie) ok = false } catch (e) {}" +
                "if (!ok) document.body.style.background = 'red';" +
                "else if (window.name === 'reloaded') document.body.style.background = 'lime';" +
                "else { window.name = 'reloaded'; document.body.style.background = 'blue';" +
                " location.hash = 'notes';" +
                " location.reload() }" +
                "</script>"
        )
        try {
            compose.setContent {
                FileContent(file, file.name, "text/html", "code", true, {}, runPages = true)
            }
            compose.waitUntil(15000) { screenContains(Color.GREEN) || screenContains(Color.RED) }
            assertFalse(screenContains(Color.RED))
        } finally {
            file.delete()
        }
    }

    @Test
    fun hidingControlsKeepsTheBottomOfATallImageInView() {
        val file = File(compose.activity.cacheDir, "tall.svg")
        file.writeText(
            """<svg xmlns="http://www.w3.org/2000/svg" width="100" height="1000"><rect y="920" width="100" height="80" fill="red"/></svg>"""
        )
        try {
            val immersive = mutableStateOf(false)
            compose.setContent {
                FileContent(
                    file,
                    file.name,
                    "image/svg+xml",
                    "image",
                    true,
                    {},
                    ImageActions(immersive.value, { immersive.value = !immersive.value }, {}),
                )
            }
            compose.waitUntil(15000) { screenContains(Color.RED) }
            val image = compose.onNodeWithTag("artifact-image-gestures")
            repeat(6) { compose.onNodeWithContentDescription("Agrandir").performClick() }
            compose.waitUntil(15000) { !screenContains(Color.RED) }
            repeat(5) { image.performTouchInput { swipeUp() } }
            compose.waitUntil(15000) { screenContains(Color.RED) }
            image.performTouchInput { click() }
            compose.waitUntil(5000) { immersive.value }
            compose.waitForIdle()
            assertTrue(screenContains(Color.RED))
        } finally {
            file.delete()
        }
    }

    @Test
    fun responsiveSvgCanPanBackToTheEdge() {
        val file = File(compose.activity.cacheDir, "responsive.svg")
        file.writeText(
            """<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%"><rect width="8%" height="100%" fill="red"/></svg>"""
        )
        try {
            compose.setContent { FileContent(file, file.name, "image/svg+xml", "image", true, {}) }
            compose.waitUntil(15000) { screenContains(Color.RED) }
            val image = compose.onNodeWithTag("artifact-image-gestures")
            image.performTouchInput { doubleClick() }
            compose.waitUntil(15000) { !screenContains(Color.RED) }
            image.performTouchInput { swipeRight() }
            compose.waitUntil(15000) { screenContains(Color.RED) }
        } finally {
            file.delete()
        }
    }

    @Test
    fun svgImageRendersWithinTheViewport() {
        val bytes =
            """<svg xmlns="http://www.w3.org/2000/svg" width="2048" height="64"><rect width="2048" height="64" fill="red"/></svg>"""
                .toByteArray()
        compose.setContent { InertWebPage(imageDocument(bytes, "image/svg+xml"), "vector.svg") }
        compose.waitUntil(15000) { screenContains(Color.RED) }
        val bitmap =
            checkNotNull(InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot())
        try {
            val renderedHeight =
                (0 until bitmap.height).count { y ->
                    bitmap.getPixel(bitmap.width / 2, y) == Color.RED
                }
            assertTrue(
                "The wide SVG must fit the viewport while preserving its aspect ratio",
                renderedHeight in 1..(bitmap.width / 32 + 2),
            )
        } finally {
            bitmap.recycle()
        }
    }

    private fun screenContains(color: Int): Boolean = screenColorCount(color) > 20

    private fun screenColorCount(vararg colors: Int): Int {
        val bitmap =
            InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot() ?: return 0
        try {
            var matches = 0
            for (y in 0 until bitmap.height step 4) for (x in 0 until bitmap.width step 4) if (
                bitmap.getPixel(x, y) in colors
            )
                matches++
            return matches
        } finally {
            bitmap.recycle()
        }
    }
}
