package build.cairn.app.system

import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import androidx.core.content.IntentCompat

/** What another app shared: text, files, or both. */
data class SharedContent(
    val text: String = "",
    val files: List<Uri> = emptyList(),
    val mediaType: String? = null,
)

/** Null when [intent] shares nothing Cairn may read. */
internal fun sharedContent(intent: Intent, packageName: String): SharedContent? {
    val streams =
        when (intent.action) {
            Intent.ACTION_SEND ->
                listOfNotNull(
                    IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                )
            Intent.ACTION_SEND_MULTIPLE ->
                IntentCompat.getParcelableArrayListExtra(
                        intent,
                        Intent.EXTRA_STREAM,
                        Uri::class.java,
                    )
                    .orEmpty()
            else -> return null
        }
    // Any app may name a file: Cairn's own private ones, or a bare path, are not theirs to send.
    val files =
        streams.distinct().filter { uri ->
            uri.scheme == ContentResolver.SCHEME_CONTENT &&
                uri.authority?.substringAfterLast('@')?.startsWith(packageName) == false
        }
    val body = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()?.trim().orEmpty()
    // Browsers send the page's title apart from its address.
    val subject = intent.getCharSequenceExtra(Intent.EXTRA_SUBJECT)?.toString()?.trim().orEmpty()
    val text =
        if (subject.isEmpty() || subject in body) body
        else listOf(subject, body).filter { it.isNotEmpty() }.joinToString("\n")
    if (text.isEmpty() && files.isEmpty()) return null
    val mediaType = intent.type?.takeUnless { '*' in it }
    return SharedContent(text, files, mediaType)
}
