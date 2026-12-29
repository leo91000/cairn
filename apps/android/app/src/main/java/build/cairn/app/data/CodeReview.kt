package build.cairn.app.data

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

@Serializable
internal data class ReviewRevision(
    val revision: String,
    val projectId: String,
    val projectName: String,
    val turnId: String,
    val kind: String,
    val status: String,
    val createdAt: String,
    val count: Int,
    val warnings: List<String>,
    val head: String? = null,
    val base: String? = null,
)

@Serializable internal data class ReviewList(val revisions: List<ReviewRevision>)

@Serializable
internal data class ReviewFile(
    val path: String,
    val oldPath: String? = null,
    val kind: String,
    val added: Int,
    val removed: Int,
    val binary: Boolean,
    val truncated: Boolean,
    val read: Boolean,
    val oldMode: String? = null,
    val newMode: String? = null,
    val oldNoNewline: Boolean = false,
    val newNoNewline: Boolean = false,
)

@Serializable
internal data class ReviewDiffLine(
    val oldLine: Int? = null,
    val newLine: Int? = null,
    val text: String,
)

@Serializable
internal data class ReviewPage(val lines: List<ReviewDiffLine>, val nextOffset: Int? = null)

@Serializable
internal data class ReviewDraft(
    val id: String,
    val path: String,
    val side: String,
    val line: Int,
    val comment: String,
    val excerpt: String,
    val stale: Boolean,
    val moved: Boolean,
)

@Serializable
internal data class ReviewDetail(
    val revision: ReviewRevision,
    val files: List<ReviewFile>,
    val drafts: List<ReviewDraft>,
    val version: String,
    val latest: Boolean,
) {
    val current: Boolean
        get() =
            latest && revision.status != "partial" && revision.base != null && revision.head != null

    val canSend: Boolean
        get() = current && drafts.isNotEmpty() && drafts.none { it.stale }
}

@Serializable internal data class ReviewGuide(val revision: ReviewRevision, val guide: String)

internal suspend inline fun <reified T> CairnApi.review(
    chatId: String,
    action: String,
    revision: String? = null,
    fields: JsonObjectBuilder.() -> Unit = {},
): T =
    send(
        "POST",
        "/chats/${segment(chatId)}/review",
        buildJsonObject {
            put("action", action)
            if (revision != null) put("revision", revision)
            fields()
        },
    )
