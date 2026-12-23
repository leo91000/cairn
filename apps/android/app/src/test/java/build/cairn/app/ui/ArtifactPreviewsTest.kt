package build.cairn.app.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.util.Base64
import android.view.View
import android.view.ViewGroup
import android.webkit.WebResourceRequest
import android.webkit.WebView
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.MemoryVault
import java.io.File
import java.io.RandomAccessFile
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ArtifactPreviewsTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun inlinePreviewKeepsTheNextLineStillThroughLoadingRevealAndFailure() {
        var bitmap by mutableStateOf<Bitmap?>(null)
        var failed by mutableStateOf(false)
        compose.setContent {
            Column(Modifier.width(256.dp)) {
                InlinePreview(16f / 9f, bitmap, failed, "Démo")
                Text("Suite")
            }
        }

        fun nextLine() = compose.onNodeWithText("Suite").fetchSemanticsNode().boundsInRoot.top
        compose.onNodeWithContentDescription("Chargement de Démo").assertIsDisplayed()
        val initial = nextLine()
        compose.runOnIdle { bitmap = Bitmap.createBitmap(32, 96, Bitmap.Config.ARGB_8888) }
        compose.onNodeWithContentDescription("Démo").assertIsDisplayed()
        assertEquals(initial, nextLine())

        compose.runOnIdle {
            bitmap = null
            failed = true
        }
        compose.onNodeWithText("Aperçu indisponible").assertIsDisplayed()
        compose.onNodeWithText("Ouvrir Démo").assertIsDisplayed()
        assertEquals(initial, nextLine())
    }

    @Test
    fun videoActionStaysInsideThePreviewAndIsReplacedOnFailure() {
        var failed by mutableStateOf(false)
        compose.setContent {
            Column(Modifier.width(256.dp)) {
                InlinePreview(16f / 9f, null, failed, "Démo", video = true)
                Text("Suite")
            }
        }

        val nextLine = compose.onNodeWithText("Suite").fetchSemanticsNode().boundsInRoot.top
        val action = compose.onNodeWithText("Démo").assertIsDisplayed()
        assertTrue(action.fetchSemanticsNode().boundsInRoot.bottom <= nextLine)
        compose.runOnIdle { failed = true }
        compose.onNodeWithText("Ouvrir Démo").assertIsDisplayed()
        compose.onNodeWithText("Démo").assertDoesNotExist()
        assertEquals(
            nextLine,
            compose.onNodeWithText("Suite").fetchSemanticsNode().boundsInRoot.top,
        )
    }

    @Test
    fun delimitedFilesKeepQuotedCellsMultilineValuesAndRaggedRows() {
        assertEquals(
            TablePreview(
                listOf(
                    listOf("name", "notes"),
                    listOf("Doe, Jane", "said \"hi\""),
                    listOf("Bob", "two\nlines"),
                ),
                2,
                false,
            ),
            parseDelimited(
                "${Char(0xFEFF)}name,notes\r\n\"Doe, Jane\",\"said \"\"hi\"\"\"\r\nBob,\"two\nlines\"\n",
                ',',
            ),
        )
        assertEquals(
            TablePreview(listOf(listOf("a", "b", "c"), listOf("1", "2")), 3, false),
            parseDelimited("a\tb\tc\n1\t2", '\t'),
        )
        val large = parseDelimited((0 until 5).joinToString("\n") { "row $it" }, ',', limit = 3)
        assertEquals(listOf(listOf("row 0"), listOf("row 1"), listOf("row 2")), large.rows)
        assertTrue(large.truncated)
        assertFalse(parseDelimited("a\nb\n", ',', limit = 2).truncated)
        assertEquals(listOf(listOf("")), parseDelimited("\"\"", ',').rows)
        assertEquals(listOf(listOf("a"), listOf("")), parseDelimited("a\n\"\"", ',').rows)
        assertTrue(parseDelimited("", ',').rows.isEmpty())
    }

    @Test
    fun wideRaggedTablesHaveBoundedCellCounts() {
        val table = parseDelimited(",".repeat(4999) + "\n" + "x\n".repeat(999), ',')
        assertEquals(200, table.rows.size)
        assertEquals(50, table.columns)
        assertTrue(table.rows.all { it.size <= 50 })
        assertTrue(table.truncated)
        assertTrue(parseDelimited("a,".repeat(50), ',').truncated)
    }

    @Test
    fun animatedImagesKeepTheirOriginalBytes() {
        val bytes = byteArrayOf(71, 73, 70, 56, 57, 97, 0, -1)
        val document = imageDocument(bytes, "image/gif")
        val data = document.substringAfter("data:image/gif;base64,").substringBefore('"')
        assertArrayEquals(bytes, Base64.decode(data, Base64.DEFAULT))
    }

    @Test
    fun markdownPreviewStopsAtTwoMiBWithoutSplittingUtf8() {
        val file = File.createTempFile("report", ".md")
        try {
            val limit = 2 * 1024 * 1024
            val exact = "é".repeat(limit / 2)
            file.writeText(exact)
            assertEquals(exact, readMarkdownPreview(file))
            file.appendText("hidden")
            assertEquals(exact, readMarkdownPreview(file))

            val prefix = "x" + exact.dropLast(1)
            file.writeText(prefix + "🌄hidden")
            assertEquals(prefix, readMarkdownPreview(file))
        } finally {
            file.delete()
        }
    }

    @Test
    fun textExcerptsPreserveMultibyteCharacters() {
        val file = File.createTempFile("excerpt", ".txt")
        try {
            val text = "é".repeat(600_000)
            file.writeText(text + "🌄")
            assertEquals(text + "🌄", readTextExcerpt(file, 1024 * 1024))
            assertEquals(text, readTextExcerpt(file, text.length + 1))
        } finally {
            file.delete()
        }
    }

    @Test
    fun copyUsesTheOriginalHtmlAcrossUnicodeChunkBoundaries() {
        val text = "x".repeat(4095) + "🌄" + "y".repeat(4096)
        val chunks = htmlSourceChunks(text)
        assertTrue(chunks.none { it.first().isLowSurrogate() || it.last().isHighSurrogate() })
        assertEquals(text, chunks.joinToString(""))
        val file = File.createTempFile("source", ".html")
        try {
            file.writeText(text)
            compose.setContent {
                FileContent(file, file.name, "text/html", "code", true, {})
            }
            compose.waitUntil(10000) {
                compose.onAllNodesWithText("Source").fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText("Source").performClick()
            compose.onNodeWithText("Copier la source").performClick()
            val clipboard =
                compose.activity.getSystemService(android.content.ClipboardManager::class.java)
            assertEquals(text, clipboard.primaryClip!!.getItemAt(0).text.toString())
        } finally {
            file.delete()
        }
    }

    @Test
    fun embeddedImageGeometryMatchesThePreview() {
        val bytes = javaClass.getResourceAsStream("/animated.gif")!!.use { it.readBytes() }
        val gif = embeddedImage(bytes, "image/gif")
        assertEquals(64f, gif.cssWidth)
        assertEquals(1f, gif.aspect)
        fun vector(root: String) = embeddedImage(root.toByteArray(), "image/svg+xml").aspect
        assertEquals(2f, vector("""<svg width="320px" height="160"/>"""))
        assertEquals(10f, vector("""<svg width="100mm" height="10mm"/>""")!!, 0.0001f)
        for (inch in listOf("1in", "2.54cm", "25.4mm", "101.6Q", "72pt", "6pc")) {
            assertEquals(inch, 2f, vector("""<svg width="$inch" height="48px"/>""")!!, 0.0001f)
        }
        assertEquals(0.5f, vector("""<svg viewBox="0, 0, 100, 200"/>"""))
        assertNull(vector("""<svg viewBox="0 0 400 100" preserveAspectRatio="none"/>"""))
        assertEquals(
            2f,
            vector(
                """<svg width="320" height="160" viewBox="0 0 400 100" preserveAspectRatio="none"/>"""
            ),
        )
        assertNull(vector("""<svg viewBox="0 0 0 0"/>"""))
        assertNull(vector("unreadable"))
    }

    @Test
    fun tablesShowEveryCell() {
        compose.setContent {
            DelimitedTable(parseDelimited("Region,Revenue\nNorth,\"1,200\"\n", ','))
        }
        compose.onNodeWithText("Region").assertExists()
        compose.onNodeWithText("1,200").assertExists()
    }

    @Test
    fun vectorImagesAndPagesRenderWithoutScriptsOrNetwork() {
        val svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>"
        val document = imageDocument(svg.toByteArray(), "image/svg+xml")
        val data = document.substringAfter("data:image/svg+xml;base64,").substringBefore('"')
        assertEquals(svg, String(Base64.decode(data, Base64.DEFAULT)))
        assertFalse("SVG markup is never parsed as HTML", document.contains("<script"))

        compose.setContent { InertWebPage("<h1>Launch ready</h1>", "launch.html") }
        compose.waitForIdle()
        val web = findWebView(compose.activity.window.decorView)!!
        assertFalse(web.settings.javaScriptEnabled)
        assertTrue(web.settings.blockNetworkLoads)
        assertFalse(web.settings.allowFileAccess)
        assertFalse(web.settings.allowContentAccess)
        assertEquals("launch.html", web.contentDescription)
        assertEquals("<h1>Launch ready</h1>", shadowOf(web).lastLoadDataWithBaseURL.data)
    }

    @Test
    fun htmlDeliverablesRunScriptsInAnIsolatedPage() {
        val file = File(compose.activity.cacheDir, "page.html")
        file.writeText("<script>document.title = 'ran'</script>")
        compose.setContent {
            InertWebPage("", "page.html", interactive = true, pageFile = file)
        }
        compose.waitForIdle()
        val web = findWebView(compose.activity.window.decorView)!!
        assertTrue(web.settings.javaScriptEnabled)
        assertFalse(web.settings.blockNetworkLoads)
        assertFalse(web.settings.domStorageEnabled)
        assertFalse(web.settings.allowFileAccess)
        assertFalse(web.settings.allowContentAccess)
        assertEquals(INTERACTIVE_PAGE_URL, shadowOf(web).lastLoadedUrl)

        val client = shadowOf(web).webViewClient
        fun request(url: String, mainFrame: Boolean = false) =
            object : WebResourceRequest {
                override fun getUrl() = Uri.parse(url)

                override fun isForMainFrame() = mainFrame

                override fun isRedirect() = false

                override fun hasGesture() = false

                override fun getMethod() = "GET"

                override fun getRequestHeaders() = emptyMap<String, String>()
            }
        // The page arrives with its policy as a header, before any of its own markup runs.
        val page = client.shouldInterceptRequest(web, request(INTERACTIVE_PAGE_URL, true))!!
        assertEquals(INTERACTIVE_PAGE_POLICY, page.responseHeaders["Content-Security-Policy"])
        assertTrue(INTERACTIVE_PAGE_POLICY.startsWith("sandbox allow-scripts allow-forms;"))
        assertTrue(INTERACTIVE_PAGE_POLICY.contains("form-action 'none'"))
        assertEquals(
            "<script>document.title = 'ran'</script>",
            page.data.bufferedReader().readText(),
        )
        assertEquals(
            null,
            client.shouldInterceptRequest(web, request("https://cdn.example/app.js")),
        )
        assertTrue(client.shouldInterceptRequest(web, request("http://cdn.example/app.js")) != null)
        assertTrue(
            client.shouldInterceptRequest(web, request("https://attacker.example", true)) != null
        )
        assertTrue(client.shouldOverrideUrlLoading(web, request("https://attacker.example", true)))
        assertFalse(client.shouldOverrideUrlLoading(web, request(INTERACTIVE_PAGE_URL, true)))
        assertTrue(
            client
                .shouldInterceptRequest(web, request("${INTERACTIVE_PAGE_URL}#notes", true))!!
                .responseHeaders
                .containsKey("Content-Security-Policy")
        )
        assertTrue(file.delete())
        val reload = client.shouldInterceptRequest(web, request(INTERACTIVE_PAGE_URL, true))!!
        assertEquals(INTERACTIVE_PAGE_POLICY, reload.responseHeaders["Content-Security-Policy"])
        assertTrue(
            reload.data.bufferedReader().use { it.readText() }.contains("Rouvrez le fichier")
        )
    }

    @Test
    fun oversizedHtmlDoesNotStartAWebView() {
        val file = File(compose.activity.cacheDir, "oversized.htm")
        RandomAccessFile(file, "rw").use { it.setLength(25L * 1024 * 1024 + 1) }
        try {
            compose.setContent {
                FileContent(file, file.name, "text/html", "code", true, {}, runPages = true)
            }
            compose.waitUntil(10000) {
                compose
                    .onAllNodesWithText("Page trop volumineuse", substring = true)
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            assertNull(findWebView(compose.activity.window.decorView))
        } finally {
            file.delete()
        }
    }

    @Test
    fun htmlOpenedOutsideTheDeliverableViewerStaysInert() {
        val file = File(compose.activity.cacheDir, "loose.html")
        file.writeText("<script>document.title = 'ran'</script>")
        val application = ApplicationProvider.getApplicationContext<Application>()
        val vm =
            ViewModelProvider(
                compose.activity,
                viewModelFactory {
                    initializer { CairnViewModel(application, MemoryVault(), beaconOrigin = "") }
                },
            )[CairnViewModel::class.java]
        try {
            compose.setContent {
                CairnTheme { FilePreview(vm, "", "loose.html", "text/html", "code", file.path) {} }
            }
            fun dialogWebView() =
                org.robolectric.shadows.ShadowDialog.getLatestDialog()?.window?.decorView?.let {
                    findWebView(it)
                }
            compose.waitUntil(15000) { dialogWebView() != null }
            assertFalse(dialogWebView()!!.settings.javaScriptEnabled)
        } finally {
            file.delete()
        }
    }

    @Test
    fun onlyDeliverablesRunHtmlScripts() {
        val file = File.createTempFile("page", ".html")
        file.writeText("<script>document.title = 'ran'</script>")
        var runPages by mutableStateOf(true)
        var active by mutableStateOf(false)
        compose.setContent {
            key(runPages, active) {
                FileContent(file, "page.html", "text/html", "code", active, {}, runPages = runPages)
                // A preloaded neighbour in the pager has no page at all until it is opened.
                if (!active) FileContent(file, "page.txt", "text/plain", "code", true, {})
            }
        }
        // The plain text sibling shows once the file has been read, so the page had its chance.
        compose.waitUntil(5000) {
            compose
                .onAllNodesWithText("<script>", substring = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }

        // Let Robolectric drain the main looper after the IO read before inspecting AndroidView.
        val root = compose.activity.window.decorView
        fun currentPage() = compose.runOnIdle { findWebView(root) }
        assertNull(currentPage())

        compose.runOnIdle {
            runPages = false
            active = true
        }
        compose.waitUntil(5000) { currentPage() != null }
        val attachment = currentPage()!!
        assertFalse(attachment.settings.javaScriptEnabled)

        compose.runOnIdle { runPages = true }
        compose.waitUntil(5000) { currentPage()?.let { it !== attachment } == true }
        assertTrue(currentPage()!!.settings.javaScriptEnabled)
        file.delete()
    }

    @Test
    fun oversizedGifsKeepTheirStaticImagePreview() {
        val bytes = javaClass.getResourceAsStream("/animated.gif")!!.use { it.readBytes() }
        // Initialize Robolectric's native decoder on the test thread before the IO preview job.
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size)!!.recycle()
        val file = File.createTempFile("large-preview", ".gif")
        file.writeBytes(bytes)
        RandomAccessFile(file, "rw").use { it.setLength(20L * 1024 * 1024 + 1) }
        val application = ApplicationProvider.getApplicationContext<Application>()
        val vm =
            ViewModelProvider(
                compose.activity,
                viewModelFactory {
                    initializer { CairnViewModel(application, MemoryVault(), beaconOrigin = "") }
                },
            )[CairnViewModel::class.java]
        try {
            compose.setContent {
                CairnTheme {
                    FilePreview(vm, "", "large.gif", "image/gif", "image", file.path) {}
                }
            }
            compose.waitUntil(15000) {
                compose
                    .onAllNodesWithContentDescription("large.gif")
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNodeWithContentDescription("large.gif").assertIsDisplayed()
            compose
                .onNodeWithText("Aperçu fixe : l’animation est limitée aux GIF de 20 Mo maximum.")
                .assertIsDisplayed()
        } finally {
            file.delete()
        }
    }

    private fun findWebView(view: View): WebView? =
        view as? WebView
            ?: (view as? ViewGroup)?.let { group ->
                (0 until group.childCount).firstNotNullOfOrNull {
                    findWebView(group.getChildAt(it))
                }
            }
}
