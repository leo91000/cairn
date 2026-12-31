package build.cairn.app.ui

import androidx.compose.runtime.*
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.put

internal data class ReviewAnchor(val side: String, val number: Int, val text: String)

/** One open conversation on one authenticated connection. Keep its private data off disk. */
@Stable
internal class CodeReviewState(
    private val api: CairnApi,
    private val chatId: String,
    private val scope: CoroutineScope,
    private val report: (Throwable) -> Unit,
) {
    var revisions by mutableStateOf<List<ReviewRevision>>(emptyList())
        private set

    var detail by mutableStateOf<ReviewDetail?>(null)
        private set

    var path by mutableStateOf<String?>(null)
        private set

    val lines = mutableStateListOf<ReviewDiffLine>()

    var nextOffset by mutableStateOf<Int?>(null)
        private set

    var unreadOnly by mutableStateOf(false)
    var filter by mutableStateOf("")
    val collapsed = mutableStateMapOf<String, Boolean>()
    var notes by mutableStateOf(false)
    var anchor by mutableStateOf<ReviewAnchor?>(null)
    var guide by mutableStateOf<String?>(null)
        private set

    private var guiding by mutableStateOf(false)
    val watchingGuide: Boolean
        get() = guiding || guide != null

    var busy by mutableStateOf(false)
        private set

    var error by mutableStateOf<String?>(null)
        private set

    var sent by mutableStateOf(false)
        private set

    private val requests = Mutex()
    private var epoch = 0L

    private fun resetFile() {
        path = null
        anchor = null
        lines.clear()
        nextOffset = null
    }

    private fun resetRevision() {
        epoch++
        resetFile()
        detail = null
        unreadOnly = false
        filter = ""
        collapsed.clear()
        notes = false
        guide = null
        sent = false
    }

    fun back(close: () -> Unit) {
        if (busy) return
        error = null
        when {
            anchor != null -> anchor = null
            notes -> notes = false
            path != null -> resetFile()
            detail != null -> resetRevision()
            else -> close()
        }
    }

    private suspend fun request(block: suspend () -> Unit) {
        requests.withLock {
            busy = true
            error = null
            try {
                block()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                failed(e)
            } finally {
                busy = false
            }
        }
    }

    private fun failed(e: Exception) {
        epoch++
        if (e is ApiException && e.status in setOf(401, 403, 404)) {
            revisions = emptyList()
            resetRevision()
            if (e.status == 401) report(e)
        }
        guide = null
        error = (e as? ApiException)?.message ?: "Revue inaccessible. Réessayez."
    }

    private fun runAction(block: suspend () -> Unit) {
        if (!busy) scope.launch(start = CoroutineStart.UNDISPATCHED) { request(block) }
    }

    /** Serialize a chat update behind any write, while invalidating a pending guide immediately. */
    suspend fun refresh() {
        epoch++
        guide = null
        request {
            val current = detail?.revision?.revision
            val loaded = api.review<ReviewList>(chatId, "list")
            currentCoroutineContext().ensureActive()
            revisions = loaded.revisions
            if (current != null) {
                if (revisions.none { it.revision == current }) resetRevision() else load(current)
            }
        }
    }

    private suspend fun load(revision: String) {
        val result = api.review<ReviewDetail>(chatId, "open", revision)
        currentCoroutineContext().ensureActive()
        check(result.revision.revision == revision)
        if (detail?.revision?.revision != revision) resetRevision()
        detail = result
    }

    fun open(revision: ReviewRevision) = runAction { load(revision.revision) }

    /** A provisional capture can supersede this guide without changing the chat stream. */
    suspend fun checkGuide(): Boolean {
        val selected = detail?.revision ?: return false
        val started = epoch
        val snapshot =
            try {
                api.review<ReviewList>(chatId, "list").revisions
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == epoch) failed(e)
                return false
            }
        currentCoroutineContext().ensureActive()
        if (started != epoch) return false
        val latest = snapshot.firstOrNull {
            it.projectId == selected.projectId && it.kind == selected.kind
        }
        if (latest?.revision == selected.revision) return true

        epoch++
        guide = null
        revisions = snapshot
        if (snapshot.none { it.revision == selected.revision }) resetRevision()
        else detail = detail?.copy(latest = false)
        return false
    }

    fun showGuide() = runAction {
        val revision = detail?.takeIf { it.current }?.revision?.revision ?: return@runAction
        val started = ++epoch
        guide = null
        guiding = true
        try {
            val response = api.review<ReviewGuide>(chatId, "guide", revision)
            if (started == epoch && response.revision.revision == revision && checkGuide()) {
                guide = response.guide
                Analytics.reviewGuided()
            }
        } finally {
            guiding = false
        }
    }

    fun showFile(file: ReviewFile) {
        if (busy) return
        resetFile()
        path = file.path
        if (!file.binary) {
            nextOffset = 0
            loadMore()
        }
    }

    fun loadMore() = runAction {
        val revision = detail?.revision?.revision ?: return@runAction
        val file = path ?: return@runAction
        val offset = nextOffset ?: return@runAction
        val page =
            api.review<ReviewPage>(chatId, "file", revision) {
                put("path", file)
                put("offset", offset)
            }
        if (detail?.revision?.revision != revision) return@runAction
        check(page.nextOffset == null || page.nextOffset > offset)
        lines.addAll(page.lines)
        nextOffset = page.nextOffset
    }

    private fun update(action: String, fields: JsonObjectBuilder.() -> Unit) = runAction {
        val revision = detail?.revision?.revision ?: return@runAction
        val response = api.review<ReviewDetail>(chatId, action, revision, fields)
        check(response.revision.revision == revision)
        if (detail?.revision?.revision != revision) return@runAction
        detail = if (detail?.latest == false) response.copy(latest = false) else response
        sent = action == "send"
        if (action == "mark" || !response.current) guide = null
        if (action == "draft") anchor = null
        if (sent) Analytics.reviewSent()
    }

    fun mark(file: ReviewFile) =
        update("mark") {
            put("path", file.path)
            put("read", !file.read)
        }

    fun add(comment: String, id: UUID) {
        val target = anchor ?: return
        val file = path ?: return
        update("draft") {
            put("id", id.toString())
            put("path", file)
            put("side", target.side)
            put("line", target.number)
            put("comment", comment.trim())
        }
    }

    fun remove(draft: ReviewDraft) = update("remove") { put("id", draft.id) }

    fun send() {
        val batch = detail?.takeIf { it.canSend } ?: return
        update("send") { put("version", batch.version) }
    }
}
