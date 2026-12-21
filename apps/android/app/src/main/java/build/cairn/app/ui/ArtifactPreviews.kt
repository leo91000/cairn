package build.cairn.app.ui

import android.graphics.BitmapFactory
import android.util.Base64
import android.util.Xml
import android.view.ViewGroup
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.center
import androidx.compose.ui.geometry.isSpecified
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.viewinterop.AndroidView
import java.io.File
import java.io.IOException
import kotlin.math.roundToInt
import org.xmlpull.v1.XmlPullParser

internal data class TablePreview(
    val rows: List<List<String>>,
    val columns: Int,
    val truncated: Boolean,
)

/** Parses RFC 4180 style CSV/TSV, bounding the rendered table to 200 rows and 50 columns. */
internal fun parseDelimited(source: String, delimiter: Char, limit: Int = 200): TablePreview {
    val rows = mutableListOf<List<String>>()
    var row = mutableListOf<String>()
    val cell = StringBuilder()
    var quoted = false
    var rowStarted = false
    var rowsTruncated = false
    var columnsTruncated = false
    val rowLimit = limit.coerceIn(1, 200)

    fun pushCell() {
        if (row.size < 50) row.add(cell.toString()) else columnsTruncated = true
        cell.clear()
    }
    val text = source.removePrefix(Char(0xFEFF).toString())
    var index = 0

    while (index < text.length) {
        val char = text[index]
        if (quoted || (char != '\n' && char != '\r')) rowStarted = true
        if (quoted) {
            if (char == '"' && text.getOrNull(index + 1) == '"') {
                if (row.size < 50) cell.append('"')
                index++
            } else if (char == '"') quoted = false else if (row.size < 50) cell.append(char)
        } else if (char == '"' && cell.isEmpty()) {
            quoted = true
        } else if (char == delimiter) {
            pushCell()
        } else if (char == '\n' || char == '\r') {
            if (char == '\r' && text.getOrNull(index + 1) == '\n') index++
            pushCell()
            rows.add(row)
            rowStarted = false
            row = mutableListOf()
            cell.clear()
            if (rows.size >= rowLimit) {
                rowsTruncated = index + 1 < text.length
                break
            }
        } else if (row.size < 50) cell.append(char)
        index++
    }

    if (!rowsTruncated && (rowStarted || cell.isNotEmpty() || row.isNotEmpty())) {
        pushCell()
        rows.add(row)
    }

    return TablePreview(rows, rows.maxOfOrNull { it.size } ?: 0, rowsTruncated || columnsTruncated)
}

@Composable
internal fun DelimitedTable(table: TablePreview) {
    Column(Modifier.horizontalScroll(rememberScrollState())) {
        table.rows.forEachIndexed { index, row ->
            Row {
                repeat(table.columns) { column ->
                    SelectionContainer {
                        Text(
                            row.getOrElse(column) { "" },
                            Modifier.width(160.dp).padding(horizontal = 8.dp, vertical = 6.dp),
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight = if (index == 0) FontWeight.SemiBold else null,
                        )
                    }
                }
            }
            HorizontalDivider(
                Modifier.width(160.dp * table.columns),
                color = MaterialTheme.colorScheme.outlineVariant,
            )
        }
    }
    if (table.truncated)
        Text(
            "Aperçu limité à ${table.rows.size} lignes et ${table.columns} colonnes. Enregistrez le fichier pour tout consulter.",
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
}

// A WebView fills the viewport, but its centered image may be much smaller.
// GIFs retain their intrinsic CSS size. SVGs scale to fit and need only a ratio.
internal data class EmbeddedImage(val html: String, val aspect: Float?, val cssWidth: Float? = null)

internal fun embeddedImage(bytes: ByteArray, mediaType: String): EmbeddedImage {
    val html = imageDocument(bytes, mediaType)
    if (mediaType == "image/gif") {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return EmbeddedImage(html, null)
        val width = bounds.outWidth.toFloat()
        return EmbeddedImage(html, width / bounds.outHeight, width)
    }

    return EmbeddedImage(html, svgAspect(bytes))
}

private fun svgAspect(bytes: ByteArray): Float? {
    // Read only root geometry. The WebView still receives the original bytes as an image.
    val root = Xml.newPullParser()
    try {
        root.setFeature(XmlPullParser.FEATURE_PROCESS_DOCDECL, false)
        root.setInput(bytes.inputStream(), null)
        if (root.nextTag() != XmlPullParser.START_TAG || root.name != "svg") return null
    } catch (_: org.xmlpull.v1.XmlPullParserException) {
        return null
    } catch (_: java.io.IOException) {
        return null
    }

    // SVG absolute lengths use CSS pixels, independent of the screen density.
    fun dimension(name: String): Float? {
        val value = root.getAttributeValue(null, name)?.trim() ?: return null
        val unit = value.takeLastWhile { it.isLetter() }
        val pixelsPerUnit =
            when (unit.lowercase()) {
                "",
                "px" -> 1f
                "in" -> 96f
                "cm" -> 96f / 2.54f
                "mm" -> 96f / 25.4f
                "q" -> 96f / 101.6f
                "pt" -> 96f / 72f
                "pc" -> 16f
                else -> return null
            }
        val length = value.dropLast(unit.length).toFloatOrNull() ?: return null
        return length * pixelsPerUnit
    }

    fun ratio(width: Float?, height: Float?): Float? {
        if (width == null || height == null || width <= 0 || height <= 0) return null
        return (width / height).takeIf { it.isFinite() && it > 0 }
    }
    ratio(dimension("width"), dimension("height"))?.let {
        return it
    }
    // A responsive SVG with no preserved aspect stretches to the viewport.
    val preserve = root.getAttributeValue(null, "preserveAspectRatio")
    if (preserve?.trim()?.split(Regex("\\s+"))?.contains("none") == true) return null

    val viewBox =
        root.getAttributeValue(null, "viewBox")?.trim()?.split(Regex("[,\\s]+"), limit = 5)
    if (viewBox?.size != 4) return null
    return ratio(viewBox[2].toFloatOrNull(), viewBox[3].toFloatOrNull())
}

/** Displays SVG or animated GIF bytes as an image, without interpreting them as HTML. */
internal fun imageDocument(bytes: ByteArray, mediaType: String): String {
    require(mediaType in listOf("image/svg+xml", "image/gif"))
    val data = Base64.encodeToString(bytes, Base64.NO_WRAP)
    val fit =
        if (mediaType == "image/svg+xml") "width:100%;height:100vh;object-fit:contain"
        else "max-width:100%;max-height:100vh"
    return "<!doctype html><meta name=\"viewport\" content=\"width=device-width\">" +
        "<body style=\"margin:0;display:grid;place-items:center;min-height:100vh\">" +
        "<img alt=\"\" style=\"$fit\" src=\"data:$mediaType;base64,$data\">"
}

// Keep each text layout small, including when a minifier emits a single long line.
internal fun htmlSourceChunks(text: String): List<String> = buildList {
    var start = 0
    while (start < text.length) {
        var end = minOf(start + 4096, text.length)
        if (end < text.length && text[end - 1].isHighSurrogate()) end--
        add(text.substring(start, end))
        start = end
    }
}

// Same policy as the web's user content loader, sent as a response header the page cannot
// outrun: an opaque origin, HTTPS resources only, no framed URLs, form submissions or base URL
// changes.
internal const val INTERACTIVE_PAGE_POLICY =
    "sandbox allow-scripts allow-forms; default-src 'none'; " +
        "script-src 'unsafe-inline' 'unsafe-eval' https: blob: data:; " +
        "style-src 'unsafe-inline' https: data:; font-src https: data:; " +
        "img-src https: data: blob:; media-src https: data: blob:; " +
        "connect-src https: data: blob:; worker-src blob:; frame-src 'none'; " +
        "object-src 'none'; form-action 'none'; base-uri 'none'"

// Never resolved: the WebView client answers it with the page itself.
internal const val INTERACTIVE_PAGE_URL = "https://deliverable.invalid/"

// The page's own address, whatever anchor it last followed.
private fun isInteractivePage(url: android.net.Uri) =
    url.buildUpon().fragment(null).build().toString() == INTERACTIVE_PAGE_URL

/** The interactive page's own document, served with [INTERACTIVE_PAGE_POLICY]. */
private fun interactivePageResponse(html: String, file: File?) =
    WebResourceResponse(
        "text/html",
        "utf-8",
        200,
        "OK",
        mapOf(
            "Content-Security-Policy" to INTERACTIVE_PAGE_POLICY,
            "Cache-Control" to "no-store",
        ),
        try {
            file?.inputStream() ?: html.byteInputStream()
        } catch (_: IOException) {
            // The cache may have been cleared between the initial load and a reload.
            "<p>Aperçu indisponible. Rouvrez le fichier.</p>".byteInputStream()
        },
    )

/**
 * Renders untrusted HTML without network, file or content access. With [interactive], scripts run
 * and HTTPS resources load under [INTERACTIVE_PAGE_POLICY], in an opaque origin without JavaScript
 * bridge, storage or top-level navigation; a reload serves the same page again.
 */
@Composable
internal fun InertWebPage(
    html: String,
    description: String,
    onInterrupted: () -> Unit = {},
    interactive: Boolean = false,
    pageFile: File? = null,
    previewOnly: Boolean = false,
    onVisible: () -> Unit = {},
    layout: @Composable (content: @Composable (Modifier) -> Unit) -> Unit = { it(Modifier) },
) {
    key(html, interactive, pageFile) {
        val notifyInterruption by rememberUpdatedState(onInterrupted)
        val notifyVisible by rememberUpdatedState(onVisible)
        var interrupted by remember { mutableStateOf(false) }
        if (interrupted) {
            Column(
                Modifier.fillMaxSize(),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Text("Aperçu interrompu", style = MaterialTheme.typography.titleMedium)
                TextButton(onClick = { interrupted = false }) { Text("Réessayer") }
            }
        } else
            layout { modifier ->
                AndroidView(
                    factory = { context ->
                        WebView(context).apply {
                            // WRAP_CONTENT makes WebView use a zero CSS viewport height, collapsing
                            // vh-sized images.
                            layoutParams =
                                ViewGroup.LayoutParams(
                                    ViewGroup.LayoutParams.MATCH_PARENT,
                                    ViewGroup.LayoutParams.MATCH_PARENT,
                                )
                            contentDescription = description
                            if (previewOnly) {
                                isFocusable = false
                                importantForAccessibility =
                                    android.view.View
                                        .IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
                            }
                            settings.javaScriptEnabled = interactive
                            settings.blockNetworkLoads = !interactive
                            settings.domStorageEnabled = false
                            settings.setGeolocationEnabled(false)
                            settings.allowFileAccess = false
                            settings.allowContentAccess = false
                            webViewClient =
                                object : WebViewClient() {
                                    override fun onPageCommitVisible(view: WebView, url: String) {
                                        if (view.isAttachedToWindow) notifyVisible()
                                    }

                                    // Every WebView sharing the dead renderer must acknowledge the
                                    // loss. Removing AndroidView triggers onRelease, never reuse
                                    // it.
                                    override fun onRenderProcessGone(
                                        view: WebView,
                                        detail: RenderProcessGoneDetail,
                                    ): Boolean {
                                        interrupted = true
                                        notifyInterruption()
                                        return true
                                    }

                                    // Only the interactive page's own reload may navigate.
                                    override fun shouldOverrideUrlLoading(
                                        view: WebView,
                                        request: WebResourceRequest,
                                    ) = !interactive || !isInteractivePage(request.url)

                                    override fun shouldInterceptRequest(
                                        view: WebView,
                                        request: WebResourceRequest,
                                    ): WebResourceResponse? =
                                        // A POST form skips shouldOverrideUrlLoading: never let a
                                        // page load anything else as the main frame.
                                        if (
                                            interactive &&
                                                request.isForMainFrame &&
                                                request.method == "GET" &&
                                                isInteractivePage(request.url)
                                        )
                                            interactivePageResponse(html, pageFile)
                                        else if (
                                            request.url.scheme == "data" ||
                                                (interactive &&
                                                    !request.isForMainFrame &&
                                                    request.url.scheme == "https")
                                        )
                                            null
                                        else WebResourceResponse("text/plain", "utf-8", null)
                                }
                            if (interactive) loadUrl(INTERACTIVE_PAGE_URL)
                            else loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
                        }
                    },
                    onRelease = { it.destroy() },
                    modifier = modifier.fillMaxSize(),
                )
            }
    }
}

/** Shares image zoom/pan and pager arbitration across bitmap and WebView previews. */
@Composable
internal fun ZoomableImage(
    active: Boolean,
    zoomChanged: (Boolean) -> Unit,
    aspect: Float? = null,
    actions: ImageActions? = null,
    cssWidth: Float? = null,
    content: @Composable (Modifier) -> Unit,
) {
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    var viewport by remember { mutableStateOf(IntSize.Zero) }
    val density = LocalDensity.current.density

    fun fittedSize(size: Size): Size {
        // With no intrinsic ratio, object-fit: contain uses the entire viewport.
        if (aspect == null) return size
        val width = minOf(size.width, size.height * aspect, cssWidth?.times(density) ?: size.width)
        return Size(width, width / aspect)
    }

    fun adjust(target: Float, focus: Offset = Offset.Unspecified, pan: Offset = Offset.Zero) {
        val next = target.coerceIn(1f, 8f)
        val size = viewport.toSize()
        val anchor = if (focus.isSpecified) focus - size.center else Offset.Zero
        val shifted = anchor + (offset - anchor) * (next / scale) + pan
        val fitted = fittedSize(size)
        val maxX = ((fitted.width * next - size.width) / 2).coerceAtLeast(0f)
        val maxY = ((fitted.height * next - size.height) / 2).coerceAtLeast(0f)
        offset = Offset(shifted.x.coerceIn(-maxX, maxX), shifted.y.coerceIn(-maxY, maxY))
        scale = next
    }

    val transform = rememberTransformableState { centroid, zoom, pan, _ ->
        adjust(scale * zoom, centroid, pan)
    }
    LaunchedEffect(active, scale) { if (active) zoomChanged(scale > 1f) }
    LaunchedEffect(active) { if (!active) adjust(1f) }
    DisposableEffect(Unit) { onDispose { zoomChanged(false) } }

    Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(
            Modifier.weight(1f).fillMaxWidth().clipToBounds().onSizeChanged {
                if (it.width == 0 || it.height == 0) return@onSizeChanged
                val before = fittedSize(viewport.toSize())
                val after = fittedSize(it.toSize())
                if (before.width > 0 && before.height > 0) {
                    offset =
                        Offset(
                            offset.x * after.width / before.width,
                            offset.y * after.height / before.height,
                        )
                }
                viewport = it
                adjust(scale)
            }
        ) {
            content(
                Modifier.fillMaxSize().graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                    translationX = offset.x
                    translationY = offset.y
                }
            )
            // Keep gestures above embedded image WebViews. Never dismiss mid-pinch.
            val tap by rememberUpdatedState(actions?.toggle)
            val close by rememberUpdatedState(actions?.dismiss)
            Box(
                Modifier.matchParentSize()
                    .testTag("artifact-image-gestures")
                    .pointerInput(Unit) {
                        detectTapGestures(
                            onTap = { tap?.invoke() },
                            onDoubleTap = { adjust(if (scale > 1f) 1f else 2.5f, it) },
                        )
                    }
                    .transformable(transform, canPan = { scale > 1f })
                    .pointerInput(scale == 1f && actions != null) {
                        if (scale != 1f || close == null) return@pointerInput
                        // Observe a single downward swipe without stealing vertical pinches.
                        awaitEachGesture {
                            val down =
                                awaitFirstDown(
                                    requireUnconsumed = false,
                                    pass = PointerEventPass.Final,
                                )
                            var drag = Offset.Zero
                            do {
                                // The pager moves this page while dragging. Observe its decision
                                // and measure physical movement in each event's coordinate space.
                                val event = awaitPointerEvent(PointerEventPass.Final)
                                val finger = event.changes.singleOrNull() ?: break
                                if (finger.id != down.id || (finger.pressed && finger.isConsumed))
                                    break
                                drag += finger.position - finger.previousPosition
                                if (!finger.pressed) {
                                    if (
                                        drag.y > 96.dp.toPx() &&
                                            drag.y > kotlin.math.abs(drag.x) * 1.4f
                                    )
                                        close?.invoke()
                                    break
                                }
                            } while (true)
                        }
                    }
            )
        }
        if (actions?.immersive != true)
            Row(verticalAlignment = Alignment.CenterVertically) {
                ActionIcon("Réduire", CairnIcons.ZoomOut, scale > 1f) { adjust(scale / 1.5f) }
                Text("${(scale * 100).roundToInt()} %", style = MaterialTheme.typography.labelLarge)
                ActionIcon("Agrandir", CairnIcons.ZoomIn, scale < 8f) { adjust(scale * 1.5f) }
                ActionIcon("Ajuster à l’écran", CairnIcons.Fit) { adjust(1f) }
            }
    }
}
