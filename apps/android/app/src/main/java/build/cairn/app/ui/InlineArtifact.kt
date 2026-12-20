package build.cairn.app.ui

import android.graphics.Bitmap
import androidx.compose.animation.Crossfade
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Deliverable
import build.cairn.app.data.artifactPathForLink
import build.cairn.app.data.path
import io.noties.markwon.AbstractMarkwonPlugin
import io.noties.markwon.MarkwonVisitor
import io.noties.markwon.core.spans.LinkSpan
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl
import org.commonmark.node.Link

private val Deliverable.htmlPage: Boolean
    get() = kind == "code" && name.substringAfterLast('.', "").lowercase() in listOf("html", "htm")

internal class ArtifactSpan(
    private val destination: String,
    private val legacyPath: String? = null,
) {
    fun resolve(
        chatId: String,
        items: List<Deliverable>,
        allowHtml: Boolean = false,
    ): Deliverable? {
        val id = reference.matchEntire(destination)?.groupValues?.get(1)
        if (id == null && legacyPath == null) return null
        return items.find {
            it.chatId == chatId &&
                (it.kind == "image" ||
                    it.kind == "video" ||
                    (allowHtml && id != null && it.htmlPage)) &&
                (it.id == id ||
                    (legacyPath != null && it.path().substringBefore('?') == legacyPath))
        }
    }
}

/** Mark image tokens during parsing. External images stay links and never use the session. */
internal class MarkdownImages(
    private val origin: HttpUrl? = null,
    private val installationId: String? = null,
) : AbstractMarkwonPlugin() {
    private fun artifact(destination: String): ArtifactSpan? {
        if (destination.startsWith("artifact:", ignoreCase = true)) return ArtifactSpan(destination)
        val server = origin ?: return null
        val url = server.resolve(destination) ?: return null
        if (
            url.host != server.host ||
                url.port != server.port ||
                url.scheme != server.scheme ||
                !privateFile.containsMatchIn(url.encodedPath)
        )
            return null

        // Never let an image use the ordinary link handler's cross-chat lookup.
        return ArtifactSpan(destination, artifactPathForLink(destination, server, installationId))
    }

    override fun configureVisitor(builder: MarkwonVisitor.Builder) {
        builder.on(org.commonmark.node.Image::class.java) { visitor, image ->
            val start = visitor.length()
            visitor.visitChildren(image)
            if (visitor.length() == start) visitor.builder().append("Image")
            val destination = image.destination
            val reference = artifact(destination)
            if (reference != null) {
                visitor.setSpans(start, reference)
            } else if (
                image.parent !is Link &&
                    (destination.startsWith("https://") || destination.startsWith("http://"))
            ) {
                val configuration = visitor.configuration()
                visitor.setSpans(
                    start,
                    LinkSpan(configuration.theme(), destination, configuration.linkResolver()),
                )
            }
        }
    }
}

internal data class MessageFiles(
    val vm: CairnViewModel,
    val chatId: String,
    val items: List<Deliverable>,
    val selected: Boolean,
    val pauseFollow: () -> Unit,
)

internal val LocalMessageFiles = compositionLocalOf<MessageFiles?> { null }

private val privateFile =
    Regex("^/api/(?:installations/[^/]+/api/)?(?:chats|runs)/[^/]+/artifacts/")
private val reference = Regex("artifact:([A-Za-z0-9_-]+)")
private const val inlineLimit = 10L * 1024 * 1024

@Composable
internal fun InlineArtifact(span: ArtifactSpan, alt: String, allowHtml: Boolean) {
    val files = LocalMessageFiles.current
    val file = files?.let { span.resolve(it.chatId, it.items, allowHtml) }
    if (files == null || file == null) {
        Text("$alt · Fichier indisponible", color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }

    val vm = files.vm
    val api = vm.api
    val open = LocalArtifactLinks.current
    if (file.htmlPage) {
        key(api, file.chatId, file.id) {
            InlinePage(files, file, alt) { open("/api" + file.path()) }
        }
        return
    }
    val preview = file.previewStatus == "ready"
    val video = file.kind == "video"
    val load = preview || (!video && file.size <= inlineLimit && file.mediaType != "image/svg+xml")
    val pending = file.previewStatus == "pending"

    // Keep the first reservation when a pending thumbnail replaces the original.
    val ratio =
        remember(api, file.chatId, file.id) {
            if (!load && !pending && !(video && file.previewStatus == "unavailable"))
                return@remember null
            val width = file.width ?: 0L
            val height = file.height ?: 0L
            if (width > 0 && height > 0) width.toFloat() / height else 16f / 9f
        }
    key(api, file.chatId, file.id, preview) {
        var bitmap by remember { mutableStateOf<Bitmap?>(null) }
        var failed by remember { mutableStateOf(false) }
        if (load)
            LaunchedEffect(Unit) {
                try {
                    val name = if (preview) "preview.png" else file.name
                    val downloaded = vm.files.fetch(api, file.path(preview), name, inlineLimit)
                    bitmap = withContext(Dispatchers.IO) { decodeSampled(downloaded, 960) }
                    failed = bitmap == null
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    failed = true
                }
            }
        Surface(
            onClick = { open("/api" + file.path()) },
            shape = MaterialTheme.shapes.medium,
            color = MaterialTheme.colorScheme.surfaceContainer,
        ) {
            if (ratio != null) {
                InlinePreview(ratio, bitmap, failed || (!load && !pending), alt, video)
            } else {
                Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (video) Icon(Icons.Default.PlayArrow, "Lire")
                    Text(alt)
                }
            }
        }
    }
}

@Composable
internal fun InlinePreview(
    ratio: Float,
    bitmap: Bitmap?,
    failed: Boolean,
    alt: String,
    video: Boolean = false,
) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val height = (maxWidth / ratio).coerceIn(96.dp, 360.dp)
        Crossfade(
            targetState = bitmap to failed,
            modifier = Modifier.fillMaxWidth().height(height),
            label = "Aperçu du fichier",
        ) { (image, error) ->
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                when {
                    image != null ->
                        Image(
                            image.asImageBitmap(),
                            if (video) null else alt,
                            Modifier.fillMaxSize(),
                        )
                    error ->
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            Icon(
                                Icons.Default.Warning,
                                null,
                                tint = MaterialTheme.colorScheme.error,
                            )
                            Text("Aperçu indisponible", style = MaterialTheme.typography.labelLarge)
                            Text(
                                "Ouvrir $alt",
                                Modifier.padding(horizontal = 12.dp),
                                color = MaterialTheme.colorScheme.primary,
                                style = MaterialTheme.typography.labelMedium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    else ->
                        CircularProgressIndicator(
                            Modifier.size(40.dp).semantics {
                                contentDescription = "Chargement de $alt"
                            },
                            strokeWidth = 3.dp,
                        )
                }
            }
        }
        if (video && !failed) {
            Surface(
                modifier = Modifier.align(Alignment.TopEnd).padding(10.dp),
                shape = CircleShape,
                color = MaterialTheme.colorScheme.inverseSurface,
                contentColor = MaterialTheme.colorScheme.inverseOnSurface,
            ) {
                Row(
                    Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(Icons.Default.PlayArrow, "Lire", Modifier.size(18.dp))
                    Text(
                        alt,
                        style = MaterialTheme.typography.labelMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun InlinePage(files: MessageFiles, file: Deliverable, alt: String, open: () -> Unit) {
    val vm = files.vm
    val limit = 512L * 1024
    var html by remember { mutableStateOf<String?>(null) }
    var failed by remember { mutableStateOf(false) }
    val api = vm.api
    if (file.size <= limit) {
        LaunchedEffect(Unit) {
            try {
                html =
                    withContext(Dispatchers.IO) {
                        val page = vm.files.fetch(api, file.path(), file.name, limit)
                        check(page.length() <= limit)
                        page.readText()
                    }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                failed = true
            }
        }
    }
    InlineHtmlPreview(html, alt, failed, files.selected, files.pauseFollow, open)
}

@Composable
internal fun InlineHtmlPreview(
    html: String?,
    alt: String,
    failed: Boolean,
    selected: Boolean,
    pauseFollow: () -> Unit,
    open: () -> Unit,
) {
    // The pager retains neighbouring chats. Dispose their renderer and its run state.
    var running by remember(html, selected) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            TextButton(onClick = open, modifier = Modifier.weight(1f)) {
                Text(if (failed) "$alt · Aperçu indisponible" else alt)
            }
            if (html != null)
                TextButton(
                    enabled = selected,
                    onClick = {
                        pauseFollow()
                        running = !running
                        if (running)
                            Analytics.track(
                                "artifact_opened",
                                mapOf("kind" to "code", "surface" to "inline"),
                            )
                    },
                ) {
                    Text(if (running) "Arrêter" else "Exécuter le HTML")
                }
        }
        html?.let {
            Box(Modifier.fillMaxWidth().height(320.dp)) {
                if (selected)
                    InertWebPage(it, alt, interactive = running) { page ->
                        page(Modifier.onFocusChanged { focus -> if (focus.hasFocus) pauseFollow() })
                    }
            }
        }
    }
}
