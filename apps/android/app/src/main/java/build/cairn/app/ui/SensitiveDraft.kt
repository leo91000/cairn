package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldBuffer
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.hiddenMarker
import build.cairn.app.data.sensitiveRanges
import build.cairn.app.data.sensitiveText
import java.util.UUID

/**
 * Only markers enter the editor (including IME composition, undo and restoration). Values live for
 * one open page and are substituted only when constructing a reviewed request.
 */
internal class SensitiveDraft : InputTransformation {
    private val values = mutableMapOf<String, String>()
    private var next = 1
    private var reviewedText = ""
    private var included by mutableStateOf(emptySet<String>())
    var confirmSend by mutableStateOf<Pair<String, Boolean>?>(null)

    private fun capture(value: String, existing: Set<String>): String {
        var marker: String
        do {
            marker = "⟦masqué ${next++}⟧"
        } while (marker in existing)
        values[marker] = value
        return marker
    }

    @OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
    override fun TextFieldBuffer.transformInput() {
        val candidate = asCharSequence().toString()
        if (candidate == originalText.toString()) return
        val insertions =
            List(changes.changeCount) {
                val range = changes.getRange(it)
                range.min until range.max
            }
        val fresh = replaceDetections(sensitiveRanges(candidate, insertions))
        mask(fresh)
    }

    private fun TextFieldBuffer.replaceDetections(
        ranges: List<IntRange>,
        fresh: Set<String> = emptySet(),
    ): Set<String> {
        val candidate = asCharSequence().toString()
        val markers = hiddenMarker.findAll(candidate).toList()
        val reserved = markers.map { it.value }.toSet()
        var markerIndex = 0
        val detections = ranges.map { range ->
            var end = range.last + 1
            // An unquoted assignment can end at the space inside a marker.
            // Keep every intersected marker whole, including earlier redactions.
            while (markerIndex < markers.size && markers[markerIndex].range.first < end) {
                end = maxOf(end, markers[markerIndex++].range.last + 1)
            }
            val original =
                hiddenMarker.replace(candidate.substring(range.first, end)) { marker ->
                    if (marker.value in fresh) values.getValue(marker.value) else marker.value
                }
            (range.first until end) to capture(original, reserved)
        }
        detections.asReversed().forEach { (range, marker) ->
            replace(range.first, range.last + 1, marker)
        }
        return detections.map { it.second }.toSet()
    }

    private fun TextFieldBuffer.mask(fresh: Set<String> = emptySet()) {
        revoke()
        val matches = sensitiveText.findAll(asCharSequence()).map { it.range }.toList()
        val context = replaceDetections(matches, fresh)
        reconcile(asCharSequence().toString())
        val count = (context + fresh).count { it in values }
        if (count > 0) Analytics.secretDetected(count)
    }

    /** Undo and redo can bypass the IME input transformation. */
    fun reconcile(text: String) {
        if (reviewedText != text && included.isNotEmpty()) revoke()
        if (values.isEmpty()) return
        val remaining = mutableSetOf<String>()
        hiddenMarker.findAll(text).forEach {
            if (!remaining.add(it.value)) values.remove(it.value)
        }
        values.keys.retainAll(remaining)
    }

    fun hide(field: TextFieldState, value: String) {
        field.edit {
            val start = selection.min
            replace(start, selection.max, value)
            val end = start + value.length
            selection = TextRange(end)
            val ranges =
                sensitiveRanges(asCharSequence().toString(), listOf(start until end), manual = true)
            mask(replaceDetections(ranges))
        }
        Analytics.secretReviewed("hide")
    }

    fun captureQueued(text: String): String {
        val reserved = hiddenMarker.findAll(text).map { it.value }.toSet()
        return sensitiveText.replace(text) { capture(it.value, reserved) }
    }

    /** A failed withdrawal may return the same message again after process restoration. */
    fun captureReturned(
        messageId: String,
        text: String,
        alreadyRestored: (String) -> Boolean,
    ): String? {
        val fresh = mutableMapOf<String, String>()
        val masked =
            sensitiveText.replace(text) {
                // Derive identity from the queue, never from a value. The leading zero separates
                // these markers from interactive captures, even when two drafts are combined.
                val id = UUID.nameUUIDFromBytes("$messageId/${fresh.size}".toByteArray())
                val marker = "⟦masqué 0${id.mostSignificantBits ushr 1}⟧"
                fresh[marker] = it.value
                marker
            }
        // Never reattach a value to a restored draft whose original has been forgotten.
        if (alreadyRestored(masked)) return null
        values.putAll(fresh)
        return masked
    }

    fun clear() {
        values.clear()
        revoke()
    }

    fun revoke() {
        reviewedText = ""
        included = emptySet()
        confirmSend = null
    }

    fun canInclude(marker: String, text: String) =
        marker in values && text.indexOf(marker) == text.lastIndexOf(marker) && marker in text

    fun included(marker: String, text: String) =
        marker in included && reviewedText == text && canInclude(marker, text)

    fun needsConfirmation(text: String) = included.isNotEmpty() && reviewedText == text

    fun include(marker: String, text: String) {
        if (!canInclude(marker, text)) return
        if (reviewedText != text) revoke()
        reviewedText = text
        included = included + marker
        Analytics.secretReviewed("include")
    }

    fun remove(marker: String, field: TextFieldState) {
        values.remove(marker)
        revoke()
        field.edit {
            hiddenMarker
                .findAll(asCharSequence().toString())
                .filter { it.value == marker }
                .toList()
                .asReversed()
                .forEach {
                    replace(it.range.first, it.range.last + 1, "")
                }
            mask()
        }
        Analytics.secretReviewed("remove")
    }

    fun ready(text: String) = !sensitiveText.containsMatchIn(text)

    fun forDelivery(text: String, body: String): String {
        require(ready(text) && !sensitiveText.containsMatchIn(body)) {
            "Vérifiez les passages masqués avant l’envoi."
        }
        val delivery =
            hiddenMarker.replace(body) {
                if (included(it.value, text)) values.getValue(it.value) else it.value
            }
        // A retry requires fresh confirmation even when the previous response was lost.
        revoke()
        return delivery
    }
}

@Composable
internal fun SensitiveDraftReview(composer: ComposerState, enabled: Boolean) {
    val text = composer.text
    val markers = remember(text) { hiddenMarker.findAll(text).map { it.value }.distinct().toList() }
    val review = composer.review
    SideEffect { review.reconcile(text) }
    if (markers.isEmpty()) return
    var open by remember(composer) { mutableStateOf(false) }
    TextButton(
        onClick = { open = true },
        enabled = enabled,
        modifier = Modifier.testTag("secret-review"),
    ) {
        Icon(CairnIcons.Key, null, Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(
            if (markers.any { review.included(it, text) }) "Envoi en clair confirmé · Vérifier"
            else "Passages masqués (${markers.size}) · Vérifier"
        )
    }
    if (open)
        AlertDialog(
            onDismissRequest = { open = false },
            properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
            title = { Text("Passages masqués") },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    Text(
                        "Les passages restent masqués à l’envoi. La détection est partielle. Pour un secret, utilisez une demande privée 1Password. Chaque passage confirmé sera envoyé en clair une fois et enregistré dans l’historique."
                    )
                    markers.forEach { marker ->
                        Spacer(Modifier.height(12.dp))
                        Text(marker, style = MaterialTheme.typography.titleMedium)
                        if (!review.canInclude(marker, text))
                            Text("Valeur oubliée ou repère copié. Ce passage restera masqué.")
                        else if (review.included(marker, text)) Text("Envoi en clair confirmé")
                        else
                            TextButton(
                                onClick = { review.include(marker, text) },
                                enabled = enabled,
                            ) {
                                Text("Ce n’est pas un secret · Inclure")
                            }
                        TextButton(
                            onClick = { review.remove(marker, composer.field) },
                            enabled = enabled,
                        ) {
                            Text("Retirer")
                        }
                    }
                }
            },
            confirmButton = { TextButton(onClick = { open = false }) { Text("Fermer") } },
        )
}

@Composable
internal fun ConfirmSensitiveSend(
    review: SensitiveDraft,
    enabled: Boolean,
    send: (String, Boolean) -> Unit,
) {
    val (mode, plan) = review.confirmSend ?: return
    AlertDialog(
        onDismissRequest = review::revoke,
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text("Envoyer en clair ?") },
        text = {
            Text(
                "Les passages sélectionnés seront visibles dans la conversation et enregistrés dans l’historique. Confirmez uniquement les fausses alertes."
            )
        },
        confirmButton = {
            TextButton(
                onClick = {
                    review.confirmSend = null
                    send(mode, plan)
                },
                enabled = enabled,
            ) {
                Text("Envoyer en clair")
            }
        },
        dismissButton = { TextButton(onClick = review::revoke) { Text("Garder masqué") } },
    )
}

@Composable
internal fun ConfirmSensitiveSteer(
    enabled: Boolean,
    dismiss: () -> Unit,
    send: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = dismiss,
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text("Transmettre ce message maintenant ?") },
        text = {
            Text(
                "Ce message en attente contient un passage qui ressemble à un secret. L’agent le recevra en clair. Confirmez uniquement s’il s’agit d’une fausse alerte."
            )
        },
        confirmButton = {
            TextButton(onClick = send, enabled = enabled) { Text("Transmettre en clair") }
        },
        dismissButton = { TextButton(onClick = dismiss) { Text("Annuler") } },
    )
}
