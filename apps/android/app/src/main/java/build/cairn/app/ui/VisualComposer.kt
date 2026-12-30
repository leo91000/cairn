package build.cairn.app.ui

import android.content.Context
import android.graphics.BitmapFactory
import android.media.ExifInterface
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import java.io.ByteArrayOutputStream
import java.io.File
import kotlin.math.roundToInt
import kotlinx.coroutines.*

internal fun decodeFrame(
    bytes: ByteArray,
    elements: List<LiveElement> = emptyList(),
    reference: String? = null,
): VisualFrame {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    require(bounds.outWidth in 1..16384 && bounds.outHeight in 1..16384)
    var sample = 1
    while (bounds.outWidth.toLong() * bounds.outHeight > 4_194_304L * sample * sample) sample *= 2
    val options = BitmapFactory.Options().apply { inSampleSize = sample }
    val image = requireNotNull(BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options))
    val rotation = runCatching {
        ExifInterface(bytes.inputStream())
            .getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
    }
        .getOrDefault(ExifInterface.ORIENTATION_NORMAL)
    return VisualFrame(orientBitmap(image, rotation), elements, reference = reference)
}

private suspend fun importedFrame(context: Context, uri: Uri) =
    withContext(Dispatchers.IO) {
        val output = ByteArrayOutputStream()
        requireNotNull(context.contentResolver.openInputStream(uri)).use { input ->
            val buffer = ByteArray(65536)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                require(output.size() + count <= MAX_ATTACHMENT_BYTES)
                output.write(buffer, 0, count)
            }
        }
        decodeFrame(output.toByteArray())
    }

internal fun CairnViewModel.openCapture(
    key: String,
    scope: String,
    editing: String?,
    frame: VisualFrame,
) {
    if (!canSaveChatDraft(key, scope)) return
    val draft = visualDraft ?: VisualDraft(key, editing)
    if (draft.draftKey != key || draft.editing != editing || draft.current != null) {
        notify("Terminez d’abord la capture déjà ouverte ou épinglée à un autre brouillon.")
        return
    }
    if (draft.pinned != null) Analytics.track("visual_comparison_opened")
    visualDraft = draft.copy(current = frame)
}

/** The system picker may recreate the activity. Bind its result to the original message. */
@Composable
internal fun rememberVisualPicker(
    vm: CairnViewModel,
    key: String,
    scope: String,
    composer: ComposerState,
): () -> Unit {
    val context = LocalContext.current
    val jobs = rememberCoroutineScope()
    var target by rememberSaveable(key, scope) { mutableStateOf<String?>(null) }
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri ->
            val expected = target
            target = null
            if (uri != null && expected != null)
                jobs.launch {
                    try {
                        val frame = importedFrame(context, uri)
                        if (expected == composer.editing.orEmpty())
                            vm.openCapture(key, scope, composer.editing, frame)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        vm.notify("Image illisible ou trop volumineuse (10 Mo maximum).")
                    }
                }
        }
    return {
        target = composer.editing.orEmpty()
        picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
    }
}

/** The original conversation may have disappeared while this draft was open. */
@Composable
internal fun ForeignCaptureNotice(vm: CairnViewModel, key: String, scope: String) {
    val other = vm.visualDraft ?: return
    if (other.draftKey == key || vm.draftScope != scope) return
    var confirming by remember(other) { mutableStateOf(false) }
    TextButton({ confirming = true }) { Text("Oublier la capture d’un autre brouillon…") }
    if (confirming)
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text("Oublier cette capture ?") },
            text = {
                Text(
                    "Les annotations et la comparaison en cours seront perdues. Le message et ses pièces jointes seront conservés."
                )
            },
            confirmButton = {
                TextButton({
                    if (vm.visualDraft === other && vm.canSaveChatDraft(key, scope))
                        vm.visualDraft = null
                    confirming = false
                }) {
                    Text("Oublier la capture")
                }
            },
            dismissButton = { TextButton({ confirming = false }) { Text("Annuler") } },
        )
}

/** A submission identifier says nothing about files added after a failed send. */
internal fun ComposerState.imagesForAnnotation(visual: VisualDraft?) = attachments.filter {
    it.editableImage && it !in visual?.originals.orEmpty()
}

/** Number the full recipient mosaic, including reused and already pinned images. */
internal fun ComposerState.imageOrdinal(image: DraftAttachment) =
    attachments
        .filter { it.attachment.family == AttachmentFamily.IMAGE }
        .indexOfFirst { it.attachment.id == image.attachment.id } + 1

@Composable
internal fun DraftImageAction(
    vm: CairnViewModel,
    draftKey: String,
    scope: String,
    composer: ComposerState,
    enabled: Boolean,
) {
    val visual = vm.visualDraft?.takeIf { it.draftKey == draftKey }
    val images = composer.imagesForAnnotation(visual)
    if (images.isEmpty()) return
    var choose by remember { mutableStateOf(false) }
    val jobs = rememberCoroutineScope()
    val edit = composer.editing
    fun open(image: DraftAttachment) {
        choose = false
        jobs.launch {
            try {
                val frame =
                    withContext(Dispatchers.IO) {
                        val file = File(checkNotNull(image.localPath))
                        require(file.length() == image.attachment.size.toLong())
                        decodeFrame(file.readBytes()).copy(replacing = image)
                    }
                if (
                    !vm.state.value.busy &&
                        composer.editing == edit &&
                        image in composer.attachments
                )
                    vm.openCapture(draftKey, scope, edit, frame)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                vm.notify("Impossible d’ouvrir cette image.")
            }
        }
    }

    TextButton(
        { if (images.size == 1) open(images.single()) else choose = true },
        enabled = enabled,
    ) {
        Text(
            if (visual?.pinned != null) "Comparer avec une pièce jointe"
            else "Annoter une pièce jointe"
        )
    }
    if (choose)
        AlertDialog(
            onDismissRequest = { choose = false },
            title = { Text("Choisir une image") },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    images.forEach { image ->
                        TextButton({ open(image) }, enabled = enabled) {
                            val index = composer.imageOrdinal(image)
                            Text("$index · ${image.attachment.name}")
                        }
                    }
                }
            },
            confirmButton = { TextButton({ choose = false }) { Text("Annuler") } },
        )
}

@Composable
internal fun VisualComposer(
    vm: CairnViewModel,
    draft: VisualDraft,
    composer: ComposerState,
    scope: String,
    enabled: Boolean,
) {
    val frame = draft.current
    val before = draft.pinned
    val originals = draft.originals
    if (frame == null) {
        if (before != null)
            Row(verticalAlignment = Alignment.CenterVertically) {
                StaticPreview(before, Modifier.width(64.dp).heightIn(max = 72.dp))
                TextButton({ vm.visualDraft = draft.reopen() }, Modifier.weight(1f)) {
                    Text("Capture épinglée · ouvrir ou comparer avec une autre image via + ou Live")
                }
                TextButton({ vm.visualDraft = null }) { Text("Retirer") }
            }
        return
    }
    val jobs = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf("") }
    var dragging by remember(frame.source) { mutableStateOf(false) }

    fun attach() {
        if (busy || dragging || vm.visualDraft !== draft) return
        busy = true
        jobs.launch {
            val initial = composer.attachments
            try {
                require(
                    originals.all { it.editableImage } &&
                        initial.containsAll(originals) &&
                        originals.distinct().size == originals.size
                )
                val staged = vm.files.stageVisuals(initial - originals.toSet(), draft.frames)
                val note = draft.caption(staged)
                if (
                    composer.attachments != initial ||
                        vm.visualDraft !== draft ||
                        composer.editing != draft.editing ||
                        !vm.canSaveChatDraft(draft.draftKey, scope) ||
                        vm.state.value.busy ||
                        composer.text.length +
                            note.length +
                            (if (note.isBlank() || composer.text.isEmpty()) 0 else 1) > 50000
                ) {
                    vm.files.discard(staged)
                    failure = "Brouillon modifié ou trop long. Vérifiez le message."
                    return@launch
                }
                composer.attachments = draft.applyTo(initial, staged)
                vm.files.discard(originals)
                draft.frames
                    .filter { it.marks.isNotEmpty() }
                    .forEach { image ->
                        Analytics.track(
                            "annotation_added",
                            mapOf(
                                "source" to if (image.reference != null) "live" else "image",
                                "count" to image.marks.size,
                                "redacted" to image.marks.any { it.tool == VisualTool.Redact },
                            ),
                        )
                    }
                if (note.isNotBlank())
                    composer.insertReviewedText(
                        composer.text.length,
                        if (composer.text.isEmpty()) note else "\n$note",
                    )
                vm.visualDraft = null
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                failure =
                    "Vérifiez les limites de pièces jointes (8 fichiers, 10 Mo chacun, 40 Mo au total)."
            } finally {
                busy = false
            }
        }
    }

    Dialog(
        onDismissRequest = {
            if (!busy) vm.visualDraft = draft.copy(current = null).takeIf { before != null }
        },
        properties =
            DialogProperties(
                usePlatformDefaultWidth = false,
                securePolicy = SecureFlagPolicy.SecureOn,
            ),
    ) {
        Surface(modifier = Modifier.fillMaxSize()) {
            Column(Modifier.safeDrawingPadding().imePadding().padding(12.dp)) {
                Text(
                    if (before == null) "Annoter une capture" else "Comparer deux captures",
                    style = MaterialTheme.typography.titleLarge,
                )
                Column(
                    Modifier.weight(1f).verticalScroll(rememberScrollState()).fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (before != null) {
                        Text("Vérifiez aussi le thème et la révision des captures.")
                        Text("Avant · ${before.dimensions}")
                        StaticPreview(before, Modifier.fillMaxWidth())
                        if (before.comment.isNotBlank()) Text(before.comment)
                        if (
                            before.dimensions != frame.dimensions || before.framing != frame.framing
                        )
                            Text(
                                "Les dimensions, l’orientation ou le cadrage diffèrent.",
                                color = MaterialTheme.colorScheme.error,
                            )
                        Text("Après · ${frame.dimensions}")
                    } else {
                        Text("Image figée · ${frame.dimensions}")
                    }
                    if (!busy) {
                        FrameEditor(frame, { dragging = it }) { next ->
                            if (!busy && vm.visualDraft === draft)
                                vm.visualDraft = draft.copy(current = next)
                        }
                    } else LinearProgressIndicator()
                    Text(
                        "Seule la copie PNG aplatie sera jointe. Les commentaires seront ajoutés au texte du brouillon."
                    )
                    if (originals.isNotEmpty())
                        Text(
                            "Les images sélectionnées seront remplacées dans le brouillon. Annuler conserve les originaux."
                        )
                    if (failure.isNotBlank()) Text(failure, color = MaterialTheme.colorScheme.error)
                    if (before == null)
                        OutlinedButton(
                            {
                                if (!dragging && vm.visualDraft === draft)
                                    vm.visualDraft = draft.pin()
                            },
                            enabled = !busy && !dragging,
                        ) {
                            Text("Épingler pour comparer")
                        }
                }
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    TextButton(
                        { vm.visualDraft = draft.copy(current = null).takeIf { before != null } },
                        enabled = !busy,
                    ) {
                        Text("Annuler")
                    }
                    Button(
                        ::attach,
                        enabled = !busy && enabled && !dragging,
                        modifier = Modifier.testTag("visual-attach"),
                    ) {
                        Text(
                            if (originals.isNotEmpty()) "Remplacer et joindre"
                            else if (before == null) "Joindre au brouillon" else "Joindre les deux"
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun FrameEditor(
    frame: VisualFrame,
    dragging: (Boolean) -> Unit,
    change: (VisualFrame) -> Unit,
) {
    var tool by rememberSaveable { mutableStateOf(VisualTool.Outline) }
    var zoom by rememberSaveable { mutableFloatStateOf(1f) }
    var pending by remember { mutableStateOf<VisualMark?>(null) }
    var missed by remember { mutableStateOf(false) }
    val add by
        rememberUpdatedState<(VisualMark?) -> Unit> { mark ->
            missed = mark == null
            if (mark != null && frame.marks.size < 32) {
                change(frame.copy(marks = frame.marks + mark))
            }
        }
    Row(
        Modifier.horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        VisualTool.entries.forEach { option ->
            if (option != VisualTool.Element || frame.elements.isNotEmpty())
                FilterChip(
                    tool == option,
                    {
                        tool = option
                        missed = false
                        pending = null
                    },
                    {
                        Text(
                            when (option) {
                                VisualTool.Outline -> "Encadrer"
                                VisualTool.Redact -> "Masquer"
                                VisualTool.Element -> "Élément"
                                VisualTool.Pan -> "Déplacer"
                                VisualTool.Crop -> "Recadrer"
                            }
                        )
                    },
                )
        }
    }
    Text(
        when {
            frame.marks.size >= 32 -> "Limite de 32 annotations atteinte."
            missed -> "Aucun élément ici. Encadrez la zone à la main."
            tool == VisualTool.Element -> "Touchez un élément de cette capture historique."
            tool == VisualTool.Pan -> "Faites glisser l’image agrandie."
            else -> "Tracez un rectangle sur la capture. Déplacer permet de faire défiler l’image."
        }
    )
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text("Zoom")
        Slider(zoom, { zoom = it }, Modifier.weight(1f), valueRange = 1f..4f)
        TextButton(
            { change(frame.copy(marks = frame.marks.dropLast(1))) },
            enabled = frame.marks.isNotEmpty(),
        ) {
            Text("Défaire")
        }
    }
    BoxWithConstraints(
        Modifier.fillMaxWidth().heightIn(max = 360.dp),
        contentAlignment = Alignment.Center,
    ) {
        val extent = frame.previewExtent(constraints.maxWidth, constraints.maxHeight, zoom)
        val gestures =
            Modifier.pointerInput(tool, frame.source, extent) {
                when (tool) {
                    VisualTool.Pan -> Unit
                    VisualTool.Element ->
                        detectTapGestures {
                            add(frame.elementAt(it.x / size.width, it.y / size.height))
                        }
                    else ->
                        awaitEachGesture {
                            val first = awaitFirstDown()
                            first.consume()
                            dragging(true)
                            try {
                                val x1 = first.position.x / size.width
                                val y1 = first.position.y / size.height
                                while (true) {
                                    val point =
                                        awaitPointerEvent().changes.firstOrNull {
                                            it.id == first.id
                                        } ?: break
                                    if (point.isConsumed) break
                                    point.consume()
                                    val x2 = (point.position.x / size.width).coerceIn(0f, 1f)
                                    val y2 = (point.position.y / size.height).coerceIn(0f, 1f)
                                    val mark =
                                        VisualMark(
                                            tool,
                                            minOf(x1, x2),
                                            minOf(y1, y2),
                                            maxOf(x1, x2),
                                            maxOf(y1, y2),
                                        )
                                    pending = mark
                                    if (!point.pressed) {
                                        if (mark.left < mark.right && mark.top < mark.bottom)
                                            add(mark)
                                        break
                                    }
                                }
                            } finally {
                                pending = null
                                dragging(false)
                            }
                        }
                }
            }
        Box(
            Modifier.verticalScroll(rememberScrollState()).horizontalScroll(rememberScrollState())
        ) {
            FramePreview(
                frame,
                previewSize(extent).then(gestures).testTag("visual-canvas"),
                pending,
            )
        }
    }
    val (comment, editComment) =
        protectedEditor(frame.comment) {
            if (it.length <= 2000) change(frame.copy(comment = it))
        }
    OutlinedTextField(
        comment,
        editComment,
        label = { Text("Commentaire pour le brouillon") },
        modifier = Modifier.fillMaxWidth().testTag("visual-comment"),
    )
}

/**
 * Fit both axes before the scroll containers lose their bounds. Even a one-pixel crop must remain
 * measurable and use the exact same canvas extent for paint and touch.
 */
internal fun VisualFrame.previewExtent(viewWidth: Int, viewHeight: Int, zoom: Float): IntSize {
    val fit = minOf(viewWidth.toFloat() / width, viewHeight.toFloat() / height)
    val scale = minOf(fit * zoom, 8191f / maxOf(width, height))
    return IntSize(
        (width * scale).roundToInt().coerceAtLeast(1),
        (height * scale).roundToInt().coerceAtLeast(1),
    )
}

@Composable
private fun previewSize(extent: IntSize) =
    with(LocalDensity.current) {
        Modifier.size(extent.width.toDp(), extent.height.toDp())
    }

@Composable
private fun StaticPreview(frame: VisualFrame, modifier: Modifier) {
    BoxWithConstraints(modifier.heightIn(max = 360.dp), contentAlignment = Alignment.Center) {
        FramePreview(
            frame,
            previewSize(frame.previewExtent(constraints.maxWidth, constraints.maxHeight, 1f)),
        )
    }
}

@Composable
private fun FramePreview(frame: VisualFrame, modifier: Modifier, pending: VisualMark? = null) {
    Canvas(
        modifier.semantics {
            contentDescription = "Capture annotée"
        }
    ) {
        drawIntoCanvas { target ->
            val canvas = target.nativeCanvas
            canvas.save()
            canvas.scale(size.width / frame.width, size.height / frame.height)
            frame.draw(canvas, pending)
            canvas.restore()
        }
    }
}
