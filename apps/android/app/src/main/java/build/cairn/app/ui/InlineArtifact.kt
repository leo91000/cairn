package build.cairn.app.ui

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.unit.dp
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.Deliverable
import build.cairn.app.data.path
import io.noties.markwon.AbstractMarkwonPlugin
import io.noties.markwon.MarkwonVisitor
import io.noties.markwon.core.spans.LinkSpan
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.commonmark.node.Link

internal class ArtifactSpan(private val destination: String) {
    fun resolve(chatId: String, items: List<Deliverable>): Deliverable? {
        val id = reference.matchEntire(destination)?.groupValues?.get(1) ?: return null
        return items.find {
            it.chatId == chatId && it.id == id && (it.kind == "image" || it.kind == "video")
        }
    }
}

/** Mark image tokens during parsing. External images stay links and never use the session. */
internal class MarkdownImages : AbstractMarkwonPlugin() {
    override fun configureVisitor(builder: MarkwonVisitor.Builder) {
        builder.on(org.commonmark.node.Image::class.java) { visitor, image ->
            val start = visitor.length()
            visitor.visitChildren(image)
            if (visitor.length() == start) visitor.builder().append("Image")
            val destination = image.destination
            if (destination.startsWith("artifact:", ignoreCase = true)) {
                visitor.setSpans(start, ArtifactSpan(destination))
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

internal class MessageFiles(
    val vm: CairnViewModel,
    val chatId: String,
    val items: List<Deliverable>,
)

internal val LocalMessageFiles = compositionLocalOf<MessageFiles?> { null }

private val reference = Regex("artifact:([A-Za-z0-9_-]+)")
private const val inlineLimit = 10L * 1024 * 1024

@Composable
internal fun InlineArtifact(span: ArtifactSpan, alt: String) {
    val files = LocalMessageFiles.current
    val file = files?.let { span.resolve(it.chatId, it.items) }
    if (files == null || file == null) {
        Text("$alt · Fichier indisponible", color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }

    val vm = files.vm
    val api = vm.api
    val open = LocalArtifactLinks.current
    val preview = file.previewStatus == "ready"
    val video = file.kind == "video"
    val load = preview || (!video && file.size <= inlineLimit && file.mediaType != "image/svg+xml")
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
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                bitmap?.let {
                    Image(it.asImageBitmap(), alt, Modifier.fillMaxWidth().heightIn(max = 360.dp))
                }
                if (bitmap == null || video)
                    Row(
                        Modifier.padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (video) Icon(Icons.Default.PlayArrow, "Lire")
                        Text(if (failed) "$alt · Aperçu indisponible" else alt)
                    }
            }
        }
    }
}
