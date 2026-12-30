package build.cairn.app.data

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.security.MessageDigest
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable

@Serializable
enum class VisualRole(val caption: String) {
    Capture("Capture"),
    Before("Avant"),
    After("Après"),
}

private val editableMediaTypes = setOf("image/png", "image/jpeg", "image/webp", "image/gif")
private val editableExtensions = setOf("png", "jpg", "jpeg", "webp", "gif")

private fun String?.baseMediaType() = orEmpty().substringBefore(';').trim().lowercase()

private fun String.isGenericMediaType() = isEmpty() || this == "application/octet-stream"

/** An import hint only. The editor still decodes and bounds the original bytes before use. */
private fun isRasterImport(name: String, mediaType: String): Boolean {
    val type = mediaType.baseMediaType()
    if (!type.isGenericMediaType()) return type in editableMediaTypes
    return name.lastIndexOf('.') > 0 &&
        name.substringAfterLast('.').lowercase() in editableExtensions
}

@Serializable
data class DraftAttachment(
    val attachment: ChatAttachment,
    val localPath: String? = null,
    /** A lost upload response does not prove that these pixels stayed on this device. */
    val uploadAttempted: Boolean = false,
    /** Local provenance set only when flattening. Imported names are never trusted. */
    val visualRole: VisualRole? = null,
) {
    val editableImage: Boolean
        get() =
            localPath != null &&
                attachment.chatId.isEmpty() &&
                !uploadAttempted &&
                isRasterImport(attachment.name, attachment.mediaType)
}

const val MAX_ATTACHMENT_BYTES = 10L * 1024 * 1024
const val MAX_MESSAGE_ATTACHMENT_BYTES = 40L * 1024 * 1024

/** Reuse keeps the existing record while enforcing the same draft limits as picked files. */
fun reuseAttachment(
    draft: List<DraftAttachment>,
    attachment: ChatAttachment,
): List<DraftAttachment> {
    if (draft.any { it.attachment.id == attachment.id }) return draft

    require(draft.size < 8) { "Vous pouvez joindre jusqu’à 8 fichiers." }
    require(draft.sumOf { it.attachment.size } + attachment.size <= MAX_MESSAGE_ATTACHMENT_BYTES) {
        "Les pièces jointes ne peuvent pas dépasser 40 Mo par message."
    }
    return draft + DraftAttachment(attachment)
}

/** A file refused before upload, shown in the composer until it is removed. */
@Serializable
data class RejectedAttachment(
    val id: String,
    val name: String,
    val mediaType: String,
    val reason: String,
)

data class StagedFiles(
    val accepted: List<DraftAttachment>,
    val refused: List<RejectedAttachment>,
)

const val MAX_MESSAGE_ATTACHMENTS = 8

class AttachmentRejected(val rejected: RejectedAttachment) : Exception(rejected.reason)

private fun tooLarge(size: Long?) =
    if (size == null) "Trop lourd (plus de 10 Mo)" else "Trop lourd (${fileSize(size)} > 10 Mo)"

class Files(private val context: Context) {
    private val cacheLock = Any()
    private var generation = 0L

    suspend fun clear() =
        withContext(Dispatchers.IO) {
            synchronized(cacheLock) {
                generation++
                File(context.cacheDir, "cairn-files").deleteRecursively()
            }
        }

    private val root
        get() = File(context.cacheDir, "cairn-files").apply { mkdirs() }

    // `mediaType` covers pasted content whose provider does not report a type.
    suspend fun stage(uri: Uri, mediaType: String? = null): DraftAttachment =
        withContext(Dispatchers.IO) {
            val expectedGeneration = synchronized(cacheLock) { generation }
            val reported = context.contentResolver.getType(uri)
            val pasted = mediaType.baseMediaType()
            val mime =
                if (reported.baseMediaType().isGenericMediaType() && pasted in editableMediaTypes)
                    pasted
                else reported ?: mediaType ?: "application/octet-stream"
            var name =
                if (mime.startsWith("image/"))
                    "image.${mime.substringAfter('/').substringBefore('+')}"
                else "pièce-jointe"
            var reportedSize: Long? = null
            context.contentResolver
                .query(
                    uri,
                    arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
                    null,
                    null,
                    null,
                )
                ?.use {
                    if (it.moveToFirst()) {
                        name = it.getString(0).orEmpty().ifBlank { name }
                        if (!it.isNull(1)) reportedSize = it.getLong(1)
                    }
                }
            val id = UUID.randomUUID().toString()
            fun rejected(size: Long?) =
                AttachmentRejected(RejectedAttachment(id, name, mime, tooLarge(size)))
            if ((reportedSize ?: 0) > MAX_ATTACHMENT_BYTES) throw rejected(reportedSize)
            val file = File(root, "$id-upload")
            try {
                var total = 0L
                requireNotNull(context.contentResolver.openInputStream(uri)) {
                        "Impossible de lire le fichier."
                    }
                    .use { input ->
                        file.outputStream().use { output ->
                            val buffer = ByteArray(65536)
                            while (true) {
                                val count = input.read(buffer)
                                if (count < 0) break
                                total += count
                                if (total > MAX_ATTACHMENT_BYTES) throw rejected(null)
                                output.write(buffer, 0, count)
                            }
                        }
                    }
                synchronized(cacheLock) {
                    if (generation != expectedGeneration) {
                        throw CancellationException("Le contexte de l’installation a changé.")
                    }
                }
                DraftAttachment(
                    ChatAttachment(
                        id = id,
                        name = name,
                        size = total.toInt(),
                        mediaType = mime,
                        kind = if (isRasterImport(name, mime)) "image" else "file",
                    ),
                    file.path,
                )
            } catch (e: Exception) {
                file.delete()
                throw e
            }
        }

    /**
     * Stages [uris] beside the files a message already has. Those over the limits are told apart;
     * one that cannot be read fails the whole selection, unless [skipUnreadable].
     */
    suspend fun stageAll(
        current: List<DraftAttachment>,
        uris: List<Uri>,
        mediaType: String? = null,
        skipUnreadable: Boolean = false,
    ): StagedFiles {
        val accepted = mutableListOf<DraftAttachment>()
        val refused = mutableListOf<RejectedAttachment>()
        var total = current.sumOf { it.attachment.size }
        try {
            for (uri in uris) {
                val draft =
                    try {
                        stage(uri, mediaType)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: AttachmentRejected) {
                        refused += e.rejected
                        continue
                    } catch (e: Exception) {
                        if (!skipUnreadable) throw e
                        refused +=
                            RejectedAttachment(
                                UUID.randomUUID().toString(),
                                "Fichier partagé",
                                mediaType ?: "application/octet-stream",
                                "Lecture impossible",
                            )
                        continue
                    }
                if (total + draft.attachment.size > MAX_MESSAGE_ATTACHMENT_BYTES) {
                    discard(listOf(draft))
                    refused +=
                        RejectedAttachment(
                            draft.attachment.id,
                            draft.attachment.name,
                            draft.attachment.mediaType,
                            "Dépasse 40 Mo pour le message",
                        )
                    continue
                }
                total += draft.attachment.size
                accepted += draft
            }
        } catch (e: Exception) {
            discard(accepted)
            throw e
        }
        return StagedFiles(accepted, refused)
    }

    /** Stage a comparison atomically. No original file is ever added to the draft. */
    internal suspend fun stageVisuals(
        current: List<DraftAttachment>,
        frames: List<VisualFrame>,
    ): List<DraftAttachment> {
        require(frames.size in 1..2 && current.size + frames.size <= MAX_MESSAGE_ATTACHMENTS)
        val expected = synchronized(cacheLock) { generation }
        val written = mutableListOf<File>()
        try {
            return withContext(Dispatchers.IO) {
                var total = current.sumOf { it.attachment.size.toLong() }
                val names =
                    (current + frames.mapNotNull { it.replacing }).mapTo(mutableSetOf()) {
                        it.attachment.name.lowercase()
                    }
                frames.mapIndexed { index, frame ->
                    val id = UUID.randomUUID().toString()
                    val file = File(root, "$id-upload")
                    written += file
                    file.outputStream().use(frame::flatten)
                    val size = file.length()
                    total += size
                    require(
                        size in 1..MAX_ATTACHMENT_BYTES && total <= MAX_MESSAGE_ATTACHMENT_BYTES
                    )
                    synchronized(cacheLock) { check(expected == generation) }
                    val previous = frame.replacing?.takeIf { it.visualRole != null }
                    val name =
                        previous?.attachment?.name
                            ?: generateSequence {
                                "capture-${UUID.randomUUID().toString().takeLast(12)}.png"
                            }
                                .first { names.add(it) }
                    val role =
                        when {
                            frames.size == 1 -> previous?.visualRole ?: VisualRole.Capture
                            index == 0 -> VisualRole.Before
                            else -> VisualRole.After
                        }
                    DraftAttachment(
                        ChatAttachment(
                            id = id,
                            name = name,
                            mediaType = "image/png",
                            size = size.toInt(),
                            kind = "image",
                        ),
                        file.path,
                        visualRole = role,
                    )
                }
            }
        } catch (e: Exception) {
            written.forEach { it.delete() }
            throw e
        }
    }

    fun discard(items: List<DraftAttachment>) {
        items.forEach { it.localPath?.let { path -> File(path).delete() } }
    }

    suspend fun fetch(
        api: CairnApi,
        path: String,
        name: String,
        maxBytes: Long = 512L * 1024 * 1024,
    ): File =
        withContext(Dispatchers.IO) {
            val expectedGeneration = synchronized(cacheLock) { generation }
            val hash =
                MessageDigest.getInstance("SHA-256")
                    .digest("${api.cacheScope}:${api.csrf}:$path".toByteArray())
                    .joinToString("") { "%02x".format(it) }
            val safeName =
                name.replace(Regex("[^\\p{L}\\p{N}._ -]"), "_").takeLast(100).ifEmpty { "fichier" }
            val file = File(root, "$hash-$safeName")
            if (file.exists()) return@withContext file
            val partial = File(root, "${UUID.randomUUID()}.part")
            try {
                api.download(path, partial, maxBytes)
                synchronized(cacheLock) {
                    if (generation != expectedGeneration) {
                        throw CancellationException("Le contexte de l’installation a changé.")
                    }
                    if (!partial.renameTo(file)) {
                        check(file.exists()) { "Impossible de conserver le fichier." }
                        partial.delete()
                    }
                }
                file
            } catch (e: Exception) {
                partial.delete()
                throw e
            }
        }

    suspend fun save(file: File, uri: Uri) =
        withContext(Dispatchers.IO) {
            requireNotNull(context.contentResolver.openOutputStream(uri)) {
                    "Impossible d’enregistrer le fichier."
                }
                .use { output -> file.inputStream().use { it.copyTo(output) } }
        }
}

fun fileSize(size: Long): String =
    when {
        size < 1024 -> "$size o"
        size < 1024 * 1024 -> "${(size + 1023) / 1024} Ko"
        else -> String.format(java.util.Locale.FRANCE, "%.1f Mo", size / (1024.0 * 1024.0))
    }
