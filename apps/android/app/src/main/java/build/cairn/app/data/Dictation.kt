package build.cairn.app.data

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import androidx.annotation.RequiresApi
import androidx.compose.runtime.*
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import build.cairn.app.analytics.Analytics
import build.cairn.app.system.DeviceCipher
import java.text.Normalizer
import java.util.Base64
import java.util.Locale
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.first
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

@Serializable internal data class DictationNode(val id: String, val name: String)

@Serializable
internal data class DictationReply(
    val nodes: List<DictationNode> = emptyList(),
    val text: String = "",
)

internal suspend fun CairnApi.dictationNodes(chatId: String): List<DictationNode> =
    send<DictationReply>(
            "POST",
            "/chats/${segment(chatId)}/dictation",
            buildJsonObject {
                put("chatId", chatId)
                put("action", "status")
            },
        )
        .nodes

/** Bound to the installation and session that accepted the audio, never the active page. */
internal class NodeTranscriptions(private val api: CairnApi) {
    private val active = ConcurrentHashMap.newKeySet<Job>()

    /** Let Beacon receive cancellation before this connection or its credentials are retired. */
    suspend fun cancelAll() {
        val pending = active.toTypedArray()
        if (pending.isEmpty()) return
        pending.forEach { it.cancel() }
        withContext(NonCancellable) {
            withTimeoutOrNull(2500L) { joinAll(*pending) }
        }
    }

    suspend fun transcribe(chatId: String, node: DictationNode, audio: ByteArray): String =
        coroutineScope {
            require(audio.isNotEmpty() && audio.size <= MAX_PCM_BYTES && audio.size % 2 == 0)
            val session = api.csrf
            check(session.isNotBlank())
            val requestId = UUID.randomUUID().toString()
            val path = "/chats/${segment(chatId)}/dictation"
            val task = coroutineContext.job
            active.add(task)
            try {
                api.send<DictationReply>(
                        "POST",
                        path,
                        buildJsonObject {
                            put("chatId", chatId)
                            put("action", "transcribe")
                            put("nodeId", node.id)
                            put("requestId", requestId)
                            put("consent", true)
                            put("audio", Base64.getEncoder().encodeToString(audio))
                        },
                    )
                    .text
            } catch (e: Exception) {
                // Closing the HTTP call alone does not stop work already dispatched through Beacon.
                withContext(NonCancellable) {
                    withTimeoutOrNull(2500L) {
                        runCatching {
                            if (api.csrf == session)
                                api.request(
                                    "POST",
                                    path,
                                    buildJsonObject {
                                        put("chatId", chatId)
                                        put("action", "cancel")
                                        put("requestId", requestId)
                                    },
                                )
                        }
                    }
                }
                throw e
            } finally {
                active.remove(task)
            }
        }
}

private const val SAMPLE_RATE = 16000
private const val MAX_PCM_BYTES = SAMPLE_RATE * 2 * 30

/** Voice stays in memory. Only the user's explicit vocabulary survives the workspace. */
internal class ProjectLexicon(private val context: Context, scope: String, project: String) {
    private val key = stringPreferencesKey("lexicon:${scope.length}:$scope:$project")
    private val cipher = DeviceCipher("cairn.lexicon.v1")

    suspend fun read() =
        withContext(Dispatchers.IO) {
            val stored =
                context.dataStore.data.first()[key]?.let { cipher.openText(it, key.name) }.orEmpty()
            require(validLexicon(stored))
            stored
        }

    suspend fun save(lexicon: String) =
        withContext(Dispatchers.IO) {
            require(validLexicon(lexicon))
            context.dataStore.edit {
                if (lexicon.isBlank()) it.remove(key)
                else it[key] = cipher.sealText(lexicon, key.name)
            }
        }
}

private fun String.alias() =
    Normalizer.normalize(this, Normalizer.Form.NFC).replace('’', '\'').lowercase(Locale.FRANCE)

internal fun sensitiveLexicon(lexicon: String): Boolean =
    sensitiveText.containsMatchIn(lexicon) ||
        lexicon.lineSequence().any { line ->
            sensitiveText.containsMatchIn(line.substringBefore('=').trim().alias()) ||
                sensitiveText.containsMatchIn(line.substringAfter('=', "").trim())
        }

private fun aliases(lexicon: String): Map<String, String>? {
    if (sensitiveLexicon(lexicon)) return null
    val result = linkedMapOf<String, String>()
    for (line in lexicon.lineSequence()) {
        if (line.isBlank()) continue
        val key = line.substringBefore('=').trim().alias()
        val value = line.substringAfter('=', "").trim()
        if (
            key.length !in 1..80 ||
                value.length !in 1..80 ||
                '=' in value ||
                key in result ||
                result.size == 64
        )
            return null
        result[key] = value
    }
    return result
}

internal fun validLexicon(lexicon: String) = aliases(lexicon) != null

internal fun correctFrench(original: String, lexicon: String): String {
    val aliases = aliases(lexicon) ?: return original
    if (aliases.isEmpty()) return original
    val choices =
        aliases.keys
            .sortedByDescending { it.length }
            .joinToString("|") { key ->
                key.split('\'').joinToString("['’]") { Regex.escape(it) }
            }
    val word = """[\p{L}\p{M}\p{N}_]"""
    return Regex("(?<!$word)(?:$choices)(?!$word)", RegexOption.IGNORE_CASE).replace(
        Normalizer.normalize(original, Normalizer.Form.NFC)
    ) {
        aliases[it.value.alias()] ?: it.value
    }
}

/** Move a caret through a replacement without ever overwriting an intervening edit. */
internal fun rebaseCaret(before: String, after: String, caret: Int): Int {
    val start = before.commonPrefixWith(after).length
    val suffix =
        before
            .commonSuffixWith(after)
            .length
            .coerceAtMost(minOf(before.length, after.length) - start)
    return when {
        caret < start -> caret
        caret >= before.length - suffix -> caret + after.length - before.length
        else -> after.length - suffix
    }
}

internal fun Context.hasMicrophoneAccess() =
    checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

internal fun Context.localSpeechAvailable() =
    Build.VERSION.SDK_INT >= 31 && SpeechRecognizer.isOnDeviceRecognitionAvailable(this)

internal enum class VoicePhase {
    Listening,
    AwaitingConsent,
    Transcribing,
    Review,
    Failed,
}

internal class VoiceDraft(
    val project: String,
    val editing: String?,
    val node: DictationNode?,
    text: String,
    caret: Int,
) {
    var phase by mutableStateOf(VoicePhase.Listening)
    var original by mutableStateOf("")
        private set

    var reviewed by mutableStateOf("")

    // Local to this review, including unsaved edits. A project preference can change
    // independently while a different conversation is open.
    var vocabulary by mutableStateOf("")

    fun receive(text: String) {
        original = protectedComment(text)
        reapply()
        phase = VoicePhase.Review
    }

    fun reapply() {
        val correction = protectedComment(correctFrench(original, vocabulary))
        reviewed = correction.takeIf { it.length <= 50000 } ?: original
    }

    var failure by mutableStateOf("")
    var job: Job? = null
    val approved = CompletableDeferred<Unit>()
    val stopped = AtomicBoolean()
    var stopLocal: (() -> Unit)? = null
    private var reference = text
    var position = caret
        private set

    fun follow(next: String) {
        if (next != reference) {
            position = rebaseCaret(reference, next, position)
            reference = next
        }
    }

    fun stop() {
        if (phase != VoicePhase.Listening) return
        phase = VoicePhase.Transcribing
        stopped.set(true)
        stopLocal?.invoke()
    }
}

/** One microphone, independent reviews. No callback targets whichever page is foreground. */
internal class Dictations(
    private val context: Context,
    private val scope: CoroutineScope,
    private val record: suspend (Context, AtomicBoolean) -> ByteArray = ::recordPcm,
    private val local: suspend (Context, VoiceDraft) -> String = { app, voice ->
        if (Build.VERSION.SDK_INT >= 31 && app.localSpeechAvailable()) localFrench(app, voice)
        else error("On-device speech recognition unavailable")
    },
) {
    private val drafts = mutableStateMapOf<String, VoiceDraft>()

    operator fun get(key: String) = drafts[key]

    fun cancel(key: String) {
        drafts.remove(key)?.job?.cancel()
    }

    fun clear() = drafts.keys.toList().forEach(::cancel)

    fun start(
        key: String,
        draft: VoiceDraft,
        lexicon: String,
        permitted: () -> Boolean,
        remote: suspend (DictationNode, ByteArray) -> String,
    ) {
        if (key in drafts) return
        require(validLexicon(lexicon))
        draft.vocabulary = lexicon
        drafts.values.forEach { it.stop() }
        drafts[key] = draft
        val node = draft.node
        val source = mapOf("destination" to if (node == null) "local" else "node")
        draft.job = scope.launch {
            Analytics.track("dictation_started", source)
            fun allowed() = permitted() && context.hasMicrophoneAccess() && drafts[key] === draft
            try {
                check(allowed())
                val result =
                    withTimeoutOrNull(120_000L) {
                        val guard = launch {
                            while (isActive) {
                                delay(150)
                                check(allowed())
                            }
                        }
                        val end = launch {
                            delay(30_000)
                            draft.stop()
                        }
                        try {
                            if (node == null) {
                                local(context, draft)
                            } else {
                                val pcm = record(context, draft.stopped)
                                try {
                                    draft.stop()
                                    check(allowed() && pcm.isNotEmpty())
                                    draft.phase = VoicePhase.AwaitingConsent
                                    draft.approved.await()
                                    check(allowed())
                                    draft.phase = VoicePhase.Transcribing
                                    remote(node, pcm)
                                } finally {
                                    pcm.fill(0)
                                }
                            }
                        } finally {
                            guard.cancel()
                            end.cancel()
                        }
                    }
                check(allowed() && !result.isNullOrBlank() && result.length <= 50000)
                draft.receive(result)
                Analytics.track("dictation_completed", source)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                draft.phase = VoicePhase.Failed
                draft.failure =
                    when {
                        !allowed() -> "Autorisation retirée. Dictée annulée."
                        node == null ->
                            "Dictée locale impossible. Vérifiez le modèle français hors ligne et le micro ou choisissez une autre destination."
                        else ->
                            "Transcription impossible. Vérifiez le micro et le nœud ou choisissez une autre destination."
                    }
                Analytics.track("dictation_failed", source)
            }
        }
    }
}

private suspend fun recordPcm(context: Context, stopped: AtomicBoolean): ByteArray =
    withContext(Dispatchers.IO) {
        val format = AudioFormat.ENCODING_PCM_16BIT
        val channels = AudioFormat.CHANNEL_IN_MONO
        val min = AudioRecord.getMinBufferSize(SAMPLE_RATE, channels, format)
        check(min > 0)
        check(
            context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        )
        val mic =
            AudioRecord(
                MediaRecorder.AudioSource.VOICE_RECOGNITION,
                SAMPLE_RATE,
                channels,
                format,
                maxOf(8192, min),
            )
        val buffer = ByteArray(MAX_PCM_BYTES)
        try {
            mic.startRecording()
            check(mic.recordingState == AudioRecord.RECORDSTATE_RECORDING)
            var size = 0
            while (!stopped.get() && size < buffer.size) {
                ensureActive()
                val count =
                    mic.read(
                        buffer,
                        size,
                        minOf(1600, buffer.size - size),
                        AudioRecord.READ_NON_BLOCKING,
                    )
                check(count >= 0)
                if (count == 0) delay(15)
                size += count
            }
            buffer.copyOf(size)
        } finally {
            mic.release()
            buffer.fill(0)
        }
    }

@RequiresApi(31)
private suspend fun localFrench(context: Context, draft: VoiceDraft): String {
    val recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
    val result = CompletableDeferred<String>()
    try {
        recognizer.setRecognitionListener(
            object : RecognitionListener {
                override fun onResults(results: Bundle?) {
                    result.complete(
                        results
                            ?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                            ?.firstOrNull()
                            .orEmpty()
                    )
                }

                override fun onError(error: Int) {
                    result.complete("")
                }

                override fun onEndOfSpeech() {
                    if (draft.phase == VoicePhase.Listening) draft.phase = VoicePhase.Transcribing
                }

                override fun onReadyForSpeech(params: Bundle?) {}

                override fun onBeginningOfSpeech() {}

                override fun onBufferReceived(buffer: ByteArray?) {}

                override fun onRmsChanged(rmsdB: Float) {}

                override fun onEvent(eventType: Int, params: Bundle?) {}

                override fun onPartialResults(partialResults: Bundle?) {}
            }
        )
        draft.stopLocal = {
            runCatching { recognizer.stopListening() }.onFailure { result.complete("") }
        }
        recognizer.startListening(
            Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                putExtra(RecognizerIntent.EXTRA_LANGUAGE, "fr-FR")
                putExtra(
                    RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                    RecognizerIntent.LANGUAGE_MODEL_FREE_FORM,
                )
                putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true)
            }
        )
        return result.await()
    } finally {
        draft.stopLocal = null
        recognizer.cancel()
        recognizer.destroy()
    }
}
