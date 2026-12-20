package build.cairn.app.ui

import android.graphics.Bitmap
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import build.cairn.app.data.Deliverable
import build.cairn.app.data.DraftAttachment
import build.cairn.app.data.fileSize
import build.cairn.app.data.path
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

internal val LocalInspectionAttachment =
    compositionLocalOf<((DraftAttachment) -> Boolean)?> { null }
private const val inspectionLimit = 64L * 1024 * 1024

@Composable
internal fun ReplyMedia(node: JsonObject, state: ReplyState, enabled: Boolean) {
    val files = LocalMessageFiles.current
    if (files == null) {
        ReplyCallout("Fichiers indisponibles dans cet aperçu.", replyPalette().lilac, icon = "📁")
        return
    }
    val view = node.getValue("inspect").jsonObject
    if (node.string("kind") == "upload") {
        InspectionUpload(node, view, files, state, enabled)
        return
    }

    fun resolve(field: String): Deliverable? =
        files.items.find {
            it.chatId == files.chatId &&
                it.id == view.string(field) &&
                it.size in 1..inspectionLimit
        }
    fun image(file: Deliverable) =
        file.kind == "image" &&
            file.mediaType in listOf("image/png", "image/jpeg", "image/gif", "image/webp")
    val file = resolve("artifact")
    val before = resolve("before")
    val valid =
        when {
            file == null -> false
            node.string("kind") == "visual" ->
                image(file) && ("before" !in view || before != null && image(before))
            "page" in view -> file.kind == "pdf" && file.mediaType == "application/pdf"
            else ->
                file.kind in listOf("video", "audio") && file.mediaType.startsWith(file.kind + "/")
        }
    if (file == null || !valid) {
        ReplyCallout(
            "Fichier indisponible, format non pris en charge ou taille supérieure à 64 Mo.",
            replyPalette().sun,
            icon = "⚠️",
        )
        return
    }
    val api = files.vm.api
    key(api, files.chatId, file.id, before?.id) {
        var opened by remember { mutableStateOf(false) }
        ReplyPill(
            listOfNotNull(file, before).joinToString(" / ") { it.name + " · v" + it.version },
            replyPalette().sky,
            icon = "📎",
        )
        ReplyButton(
            if (opened) "Fermer l’aperçu" else "Charger l’aperçu",
            { opened = !opened },
            icon = if (opened) "✖" else "👁",
            enabled = enabled,
        )
        if (opened) {
            var local by remember { mutableStateOf<File?>(null) }
            var images by remember { mutableStateOf(emptyList<Bitmap>()) }
            var failed by remember { mutableStateOf(false) }
            LaunchedEffect(Unit) {
                try {
                    suspend fun fetch(item: Deliverable) =
                        files.vm.files.fetch(api, item.path(), item.name, inspectionLimit)
                    if (image(file)) {
                        images =
                            withContext(Dispatchers.IO) {
                                listOfNotNull(file, before).map {
                                    requireNotNull(decodeSampled(fetch(it), 1200))
                                }
                            }
                    } else local = fetch(file)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    failed = true
                }
            }
            val content = local
            when {
                failed ->
                    ReplyCallout(
                        "Aperçu indisponible. Fermez puis réessayez.",
                        replyPalette().peach,
                        icon = "⛔",
                    )
                images.isNotEmpty() -> InspectionImages(view, images, file.title, before?.title)
                content == null -> LinearProgressIndicator(Modifier.fillMaxWidth())
                else ->
                    Box(Modifier.fillMaxWidth().height(340.dp)) {
                        if ("page" in view) {
                            key(view.number("page")) {
                                NativePdf(content, true, {}, view.number("page")!!.toInt())
                            }
                        } else
                            NativeMedia(
                                content,
                                true,
                                file.title.takeIf { file.kind == "audio" },
                                view.number("start")!!.toInt(),
                                view.number("end")!!.toInt(),
                                view.items("cues").map {
                                    it.number("at")!!.toInt() to it.string("text")
                                },
                            )
                    }
            }
        }
    }
}

@Composable
private fun InspectionImages(
    view: JsonObject,
    images: List<Bitmap>,
    title: String,
    before: String?,
) {
    val region = view.getValue("region").jsonObject
    val split = (view.number("split") ?: 50.0).toFloat() / 100f
    val mode = view.string("mode")
    val ratio = images.first().width.toFloat() / images.first().height
    @Composable
    fun picture(index: Int, modifier: Modifier) {
        val image = images[index]
        Box(
            modifier
                .clipToBounds()
                .drawWithContent {
                    if (index == 1 && mode == "wipe") {
                        val layer = this
                        clipRect(right = size.width * split) { layer.drawContent() }
                    } else drawContent()
                }
                .graphicsLayer {
                    val zoom = (view.number("zoom") ?: 100.0).toFloat() / 100f
                    scaleX = zoom
                    scaleY = zoom
                    transformOrigin =
                        TransformOrigin(
                            (view.number("panX") ?: 50.0).toFloat() / 100f,
                            (view.number("panY") ?: 50.0).toFloat() / 100f,
                        )
                    if (index == 1 && mode == "overlay") alpha = split
                }
        ) {
            Image(
                image.asImageBitmap(),
                if (index == 0) title else before,
                Modifier.fillMaxSize(),
                contentScale = ContentScale.FillBounds,
            )
            Canvas(Modifier.fillMaxSize()) {
                fun part(field: String) = region.number(field)!!.toFloat() / 100f
                val position = Offset(size.width * part("x"), size.height * part("y"))
                val extent = Size(size.width * part("width"), size.height * part("height"))
                drawRect(Color.Black, position, extent, style = Stroke(4.dp.toPx()))
                drawRect(Color.Yellow, position, extent, style = Stroke(2.dp.toPx()))
            }
        }
    }
    if (mode == "split" && images.size == 2) {
        Row(Modifier.fillMaxWidth().heightIn(max = 480.dp)) {
            images.forEachIndexed { index, image ->
                picture(
                    index,
                    Modifier.weight(1f).aspectRatio(image.width.toFloat() / image.height),
                )
            }
        }
    } else
        Box(Modifier.fillMaxWidth().heightIn(max = 480.dp).aspectRatio(ratio)) {
            images.indices.forEach { picture(it, Modifier.fillMaxSize()) }
        }
}

internal class ReplyUploadState(private val storage: build.cairn.app.data.Files) {
    val picked = mutableStateOf<Uri?>(null)
    val staged = mutableStateOf<DraftAttachment?>(null)
    val preview = mutableStateOf<Bitmap?>(null)
    val notice = mutableStateOf("")

    fun clear() {
        staged.value?.let { storage.discard(listOf(it)) }
        staged.value = null
        picked.value = null
        preview.value = null
        notice.value = ""
    }
}

@Composable
private fun InspectionUpload(
    node: JsonObject,
    view: JsonObject,
    files: MessageFiles,
    state: ReplyState,
    enabled: Boolean,
) {
    val attach = LocalInspectionAttachment.current
    val storage = files.vm.files
    val held = state.uploads.getOrPut(node.string("id")) { ReplyUploadState(storage) }
    var picked by held.picked
    var staged by held.staged
    var preview by held.preview
    var notice by held.notice
    fun clear() = held.clear()
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            if (uri != null) {
                clear()
                picked = uri
            }
        }
    LaunchedEffect(picked) {
        val uri = picked ?: return@LaunchedEffect
        if (staged != null || notice.isNotEmpty()) return@LaunchedEffect
        // The user can leave before the staging call resumes on the UI thread.
        // Retain the local file for cleanup until the preview takes ownership.
        var pending: DraftAttachment? = null
        try {
            val selected =
                withContext(Dispatchers.IO) {
                    storage.stage(uri).also { pending = it }
                }
            require(selected.attachment.size > 0) { "Choisissez un fichier non vide." }
            if (picked != uri) return@LaunchedEffect
            staged = selected
            pending = null
            if (selected.attachment.kind == "image") {
                preview =
                    withContext(Dispatchers.IO) {
                        decodeSampled(File(requireNotNull(selected.localPath)), 1200)
                    }
                if (preview == null) notice = "Aperçu indisponible."
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            notice = e.message ?: "Réessayez avec un autre fichier."
        } finally {
            pending?.let { storage.discard(listOf(it)) }
        }
    }
    ReplyButton(
        "Choisir un fichier ou une photo",
        { picker.launch(arrayOf("*/*")) },
        icon = "📷",
        enabled = enabled && attach != null,
    )
    if (picked != null && staged == null && notice.isEmpty())
        LinearProgressIndicator(Modifier.fillMaxWidth())
    if (notice.isNotEmpty()) ReplyCallout(notice, replyPalette().sun, icon = "ℹ️")
    staged?.let { selected ->
        val item = selected.attachment
        ReplyPill(
            item.name + " · " + fileSize(item.size.toLong()) + " · " + item.mediaType,
            replyPalette().sky,
            icon = "📎",
        )
        preview?.let { InspectionImages(view, listOf(it), item.name, null) }
        Text(
            "L’agent recevra le fichier original entier après l’envoi. Ajoutez la note séparément pour citer la zone " +
                view.string("selection"),
            style = MaterialTheme.typography.bodySmall,
            color = replyPalette().muted,
        )
        ReplyButton(
            "Joindre l’original au brouillon",
            {
                if (attach?.invoke(selected) == true) {
                    staged = null
                    clear()
                    notice =
                        "Fichier ajouté au brouillon. Vérifiez ou retirez la pièce jointe avant l’envoi."
                } else notice = "Ajout impossible. Vérifiez le brouillon puis réessayez."
            },
            style = ReplyButtonStyle.Primary,
            icon = "📎",
            enabled = enabled && attach != null,
        )
        ReplyButton(
            "Ajouter la note de zone",
            {
                state.ask(node.string("label") + " · " + item.name + " " + view.string("selection"))
            },
            style = ReplyButtonStyle.Quiet,
            icon = "📝",
            enabled = enabled,
        )
    }
    if (picked != null)
        ReplyButton(
            "Retirer",
            { clear() },
            style = ReplyButtonStyle.Danger,
            icon = "✖",
            enabled = enabled,
        )
}
